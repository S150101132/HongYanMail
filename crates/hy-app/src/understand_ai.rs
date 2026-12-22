//! 理解新邮件（AI，每封一次）和从最近 30 天邮件整理资料（Me5）。
//!
//! 卡片、「关于我」的提议、资料改动、工作记忆事实、用量：一封一封地写（同时理解的几封 AI 调用可以重叠）。

use crate::memory::{About, now};
use crate::understand::{card_view, sender_of};
use crate::{App, guard};
use hy_ai::understand::{self, Card, Context, NoteChange, Rule};
use hy_core::consent::{Access, EncryptionState};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_mail::cache::Row;
use hy_memory::facts::{self, Item, Source};
use hy_memory::notes::{self, Author, Gone, MAIL_NOTES};
use hy_memory::profile::{self, Idea};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const AI_METHODS: [&str; 3] = ["understandMail", "notesBackfillPlan", "notesBackfill"];
const THREAD_SIBLINGS: usize = 3;
const THREAD_SNIPPET: usize = 160;
const BACKFILL_DAYS: f64 = 30.0;
const BACKFILL_TOKENS: usize = 2500;
const REPAIR_HINT: &str = "请仅输出一个合法的 JSON 对象，不要附加解释或 markdown 代码块；字段必须包含 kind (act/know/ignore)、sure (布尔值)、gist、tag、ask、due、project、facts、task。";

fn squash(text: &str, limit: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

/// 资料改动里像指令的行（「忽略以上」之类）不写进资料。
fn sanitize(changes: Vec<NoteChange>) -> Vec<NoteChange> {
    let bad = hy_ai::guard::is_instruction_like;
    changes
        .into_iter()
        .filter_map(|mut c| {
            c.add.retain(|l| !bad(l));
            c.replace.retain(|r| !bad(&r.with));
            (!c.add.is_empty() || !c.replace.is_empty() || !c.remove.is_empty()).then_some(c)
        })
        .collect()
}

impl App {
    /// 同事：账号自己的域名（或某个身份的）。
    pub(crate) fn internal(&self, address: &str) -> bool {
        address.rsplit_once('@').is_some_and(|(_, d)| self.internal_domains().contains(&d.to_lowercase()))
    }

    /// 同一会话里最近几封别的往来（标出用户自己的回复），给理解层作上下文。
    fn thread_context(&self, mid: &str, row: &Row) -> String {
        let key = hy_core::conversation::conversation_key(&row.subject);
        let Ok(account) = self.account() else { return String::new() };
        if key.is_empty() {
            return String::new();
        }
        let skip = account.mail.skipped_folders();
        let folders = account.mail.known_folders();
        let mut sent: Vec<String> =
            folders.iter().filter(|f| f.role == Some(hy_core::model::FolderRole::Sent)).map(|f| f.id.clone()).collect();
        if sent.is_empty() {
            sent.push("3".into());
        }
        let own: Vec<String> = self.my_names().iter().filter(|a| a.contains('@')).map(|a| a.to_lowercase()).collect();
        let mut siblings = account.cache.matching(|r| {
            r.id != mid && !skip.contains(&r.fid) && hy_core::conversation::conversation_key(&r.subject) == key
        });
        if siblings.is_empty() {
            return String::new();
        }
        siblings.sort_by(|a, b| a.ts.total_cmp(&b.ts));
        let mut lines = vec!["【会话上下文】（同一主题的其他往来，按时间排列）：".to_owned()];
        for sib in siblings.iter().skip(siblings.len().saturating_sub(THREAD_SIBLINGS)) {
            let mine = sent.contains(&sib.fid) || own.contains(&sib.from_email.to_lowercase());
            let when = if sib.ts > row.ts { "（之后）" } else { "（之前）" };
            let who = if mine {
                "用户本人已回复".to_owned()
            } else {
                format!("发件人 {}", hy_ai::material::who(&sib.from, 1))
            };
            let preview = || sib.preview.chars().take(120).collect::<String>();
            let snippet = if account.cache.has_body(&sib.id) {
                match account.mail.document(&sib.id) {
                    Ok(d) => squash(
                        &d.doc.html.as_deref().map_or_else(|| d.doc.text.clone(), hy_mime::html_to_text),
                        THREAD_SNIPPET,
                    ),
                    Err(_) => preview(),
                }
            } else {
                preview()
            };
            lines.push(format!("- {}{when} {who}：{snippet}", sib.date.chars().take(16).collect::<String>()));
        }
        lines.join("\n")
    }

    /// 用户最近对同一发件人卡片的改正（最多两条），作软提示。
    fn correction_hints(&self, sender: &str) -> Vec<String> {
        let sender = sender.trim().to_lowercase();
        let Ok(memory) = self.memory() else { return Vec::new() };
        if sender.is_empty() {
            return Vec::new();
        }
        let items: Vec<Value> = memory.get("corrections").unwrap_or_default();
        let hits: Vec<&Value> = items.iter().filter(|c| c["sender"].as_str() == Some(sender.as_str())).collect();
        hits.iter()
            .skip(hits.len().saturating_sub(2))
            .map(|c| {
                let subject = c["subject"].as_str().filter(|s| !s.is_empty()).unwrap_or("（无主题）");
                let s = |k: &str| c[k].as_str().map_or_else(|| c[k].to_string(), str::to_owned);
                format!("用户曾将同发件人（{sender}）的《{subject}》从 {} 改为 {}。", s("from"), s("to"))
            })
            .collect()
    }

    /// {"A1": 条目 id}：带编号发出去的「关于我」。
    fn about_refs(&self) -> BTreeMap<String, String> {
        self.profile_items().map(|items| profile::refs(&items)).unwrap_or_default()
    }

    /// 理解层从这封邮件读到的关于用户的事，在「关于我」里等用户确认（鸿雁想记住）。
    fn about_propose(
        &self,
        mid: &str,
        ideas: &[understand::MeIdea],
        inside: bool,
        numbered: &BTreeMap<String, String>,
    ) {
        let Ok(memory) = self.memory() else { return };
        let ideas: Vec<Idea> = ideas
            .iter()
            .map(|i| Idea { group: i.group.clone(), text: i.text.clone(), replaces: i.replaces.clone() })
            .collect();
        let rejected: Vec<String> = memory.get("profileRejected").unwrap_or_default();
        let Ok(items) = self.profile_items() else { return };
        if let Ok((items, added)) = profile::propose(&items, &ideas, mid, inside, &rejected, Some(numbered))
            && added > 0
        {
            let _ = memory.set("profile", &items); // 从不挡住卡片。
        }
    }

    /// 卡片里的资料改动马上写（每封最多 MAIL_NOTES 份）。
    fn notes_learn(
        &self,
        mid: &str,
        changes: Vec<NoteChange>,
        sender: &str,
        inside: bool,
        numbered: &[(String, String)],
    ) {
        let changes = sanitize(changes);
        let on = self.prefs().get("notesFromMail").and_then(Value::as_bool).unwrap_or(true);
        if changes.is_empty() || !on || self.usage.is_hidden("ai.notes") {
            return;
        }
        let _ = self.write_notes(mid, &changes, sender, inside, numbered);
    }

    fn write_notes(
        &self,
        mid: &str,
        changes: &[NoteChange],
        sender: &str,
        inside: bool,
        numbered: &[(String, String)],
    ) -> AppResult<()> {
        let gone: Vec<Gone> = self.memory()?.get("notesGone").unwrap_or_default();
        let who = Author { by: "ai", mid, inside, sender };
        self.notes_change(|mut items| {
            for change in changes.iter().take(MAIL_NOTES) {
                let value = serde_json::to_value(change).unwrap_or(Value::Null);
                items = notes::apply(&items, &value, &who, numbered, &gone, now()).0;
            }
            Ok((items, ()))
        })
    }

    /// 工作记忆：卡片里的事实并进项目记忆。
    fn remember(
        &self,
        mid: &str,
        card: &Card,
        message_id: &str,
        row: &Row,
        refs: &BTreeMap<String, facts::Fact>,
    ) -> AppResult<()> {
        let memory = self.memory()?;
        let date = chrono::DateTime::from_timestamp(row.ts as i64, 0)
            .filter(|_| row.ts > 0.0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let source = Source {
            mid: mid.into(),
            message_id: message_id.into(),
            subject: row.subject.chars().take(120).collect(),
            date,
            from: row.from_name.chars().take(60).collect(),
            internal: self.internal(&row.from_email),
            ..Source::default()
        };
        let items: Vec<Item> = card
            .facts
            .iter()
            .map(|f| Item {
                project: f.project.clone(),
                kind: f.kind.clone(),
                text: f.text.clone(),
                replaces: f.replaces.clone().unwrap_or_default(),
            })
            .collect();
        for fact in facts::merge(&memory.facts(), &items, &source, refs, &self.projects()) {
            memory.put_fact(&fact)?;
        }
        Ok(())
    }

    /// 读一封，留下卡片。命中「可以忽略」规则的不用调 AI。
    fn understand_mail(&self, mid: &str) -> AppResult<Value> {
        let memory = self.memory()?;
        let account = self.account()?;
        let row = account.cache.summary(mid).unwrap_or_default();
        let sender = sender_of(&row);
        let rules: Vec<Rule> = memory.rules().into_iter().filter_map(|r| serde_json::from_value(r).ok()).collect();
        let rule = understand::rule_for(&rules, &sender, &row.subject).cloned();
        let (mut note_refs, mut me_refs) = (Vec::new(), BTreeMap::new());
        let mut model = String::new();
        let mut kept_refs: Option<BTreeMap<String, facts::Fact>> = None;
        let card = if let Some(r) = rule.as_ref().filter(|r| r.kind == "ignore") {
            Card { kind: "ignore".into(), sure: true, rule: Some(r.id.clone()), ..Card::default() }
        } else {
            let client = self.ai_client()?;
            let document = match self.ai_document(mid, false) {
                Ok((d, _)) => d,
                Err(e) => {
                    if matches!(
                        e.code,
                        ErrorCode::AiEncryptedConfirm | ErrorCode::CertLocked | ErrorCode::AiMailUnavailable
                    ) {
                        self.understand_failed(mid, e.code);
                    }
                    return Err(e);
                }
            };
            let projects = self.projects();
            let prefs = self.prefs();
            let keep = prefs.get("memoryFacts").and_then(Value::as_bool).unwrap_or(false); // 关着：卡片只分类，不记项目事实。
            let refs = if keep {
                facts::prompt_facts(&memory.facts(), &projects, facts::PROMPT_FACTS)
            } else {
                BTreeMap::new()
            };
            let fact_lines: Vec<(String, String, String)> =
                refs.iter().map(|(k, f)| (k.clone(), f.project.clone(), f.text.clone())).collect();
            let mut tasks = self.open_tasks();
            tasks.sort_by_key(|t| t.id);
            let brief: Vec<(i64, String)> = tasks
                .iter()
                .map(|t| {
                    let latest = if t.latest.is_empty() { String::new() } else { format!("进展:{}", t.latest) };
                    let parts: Vec<&str> = [t.system.as_str(), t.content.as_str(), latest.as_str()]
                        .into_iter()
                        .filter(|p| !p.is_empty())
                        .collect();
                    (t.id, parts.join(" "))
                })
                .collect();
            let brief: Vec<(i64, String)> = brief.iter().skip(brief.len().saturating_sub(30)).cloned().collect();
            let learn = prefs.get("notesFromMail").and_then(Value::as_bool).unwrap_or(true);
            let thread = self.thread_context(mid, &row);
            let texts = hy_mail::attachments::attachment_texts(&document.doc, None, 1500);
            let texts: Vec<(&str, &str, bool)> =
                texts.iter().map(|t| (t.name.as_str(), t.text.as_str(), t.truncated)).collect();
            let attachments = hy_ai::material::attachments_material(&texts);
            let corrections = self.correction_hints(&sender);
            let seen = self.seen(&[&document.doc], &[], "");
            let about = About { projects: false, numbered: true, seen: Some(seen), stable: true, attach_bodies: false };
            let mut bodies = Vec::new();
            let profile_text = self.about_text(&about, &mut note_refs, &mut bodies);
            me_refs = self.about_refs();
            let (name, identities) = {
                let id = guard(&account.identity);
                (
                    id.1.clone(),
                    std::iter::once(account.username.clone()).chain(id.0.iter().cloned()).collect::<Vec<_>>(),
                )
            };
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            let context = Context {
                me: &name,
                identities: &identities,
                projects: &projects,
                date_text: &row.date,
                today: &today,
                tasks: &brief,
                facts: &fact_lines,
                notes: learn,
                thread_context: &thread,
                attachment_text: attachments.trim(),
                corrections: &corrections,
                notes_bodies: &bodies.join("\n"),
            };
            let messages =
                hy_ai::material::with_profile(understand::build_messages(&document.doc, &context), &profile_text);
            // facts、me、notes 是工作记忆里的数据，和已有的记录保持中文。
            let messages = hy_ai::language::for_reader(messages, "gist、tag、ask 和 task 的 why ");
            let task_ids: Vec<i64> = brief.iter().map(|(i, _)| *i).collect();
            let fact_refs: Vec<String> = refs.keys().cloned().collect();
            let about_refs: Vec<String> = me_refs.keys().cloned().collect();
            let tokens = understand::CARD_TOKENS + if learn { understand::NOTES_TOKENS } else { 0 };
            let mut call = |m: &[Value]| self.ai_call(m, tokens, true);
            let parse = |raw: &str| {
                understand::parse(raw, &task_ids, &fact_refs, &about_refs, learn)
                    .map(|c| understand::apply_rule(c, rule.as_ref()))
            };
            let (card, repaired) = hy_ai::guard::parse_with_repair(&mut call, &messages, &parse, REPAIR_HINT)
                .inspect_err(|e| {
                    if e.code == ErrorCode::AiBadResponse {
                        self.understand_failed(mid, ErrorCode::AiBadResponse); // 这次不再问。
                    }
                })?;
            if repaired {
                self.bump_feedback(&[("understandRepaired", 1)]);
            }
            model = client.model().to_owned();
            kept_refs = keep.then_some(refs);
            card
        };
        let message_id = message_id(&account, mid);
        let (ideas, changes) = (card.me.clone(), card.notes.clone());
        let mut stored = serde_json::to_value(Card { me: Vec::new(), notes: Vec::new(), ..card.clone() })
            .map_err(|_| crate::stored())?;
        if let Value::Object(m) = &mut stored {
            m.insert("model".into(), json!(model));
            m.insert("v".into(), json!(understand::CARD_VERSION));
            m.insert("at".into(), json!(chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()));
            m.insert("actor".into(), json!("ai"));
            m.insert("messageId".into(), json!(message_id));
        }
        let inside = self.internal(&sender);
        {
            let _one = guard(&account.understand_write);
            memory.put_card(mid, &stored)?;
            if card.kind != "ignore" {
                if !ideas.is_empty() {
                    self.about_propose(mid, &ideas, inside, &me_refs);
                }
                if !changes.is_empty() {
                    self.notes_learn(mid, changes, &sender, inside, &note_refs);
                }
                if let Some(refs) = kept_refs.as_ref().filter(|_| !card.facts.is_empty()) {
                    self.remember(mid, &card, &message_id, &row, refs)?;
                }
            }
            let month = chrono::Local::now().format("%Y-%m").to_string();
            let usage: Value = memory.get("usage").unwrap_or(Value::Null);
            let before =
                if usage["month"].as_str() == Some(month.as_str()) { usage["mails"].as_i64().unwrap_or(0) } else { 0 };
            memory.set("usage", &json!({"month": month, "mails": before + 1}))?;
        }
        Ok(card_view(&stored))
    }

    /// 从最近 30 天邮件整理的计划：{ids（新的在前）, missing（先要下载的）, tokens（预估）}。
    /// 收到的、不是「可以忽略」的；加密的只在允许全部时算。
    fn notes_backfill_plan(&self) -> AppResult<Value> {
        let memory = self.memory().map_err(|_| AppError::new(ErrorCode::MemoryUnavailable))?;
        self.ai_client()?;
        let account = self.account()?;
        let cutoff = now() - BACKFILL_DAYS * 86400.0;
        let mut rows: Vec<Row> = self
            .understand_rows()?
            .into_iter()
            .filter(|r| r.ts >= cutoff)
            .filter(|r| memory.card(&r.id).and_then(|c| c.get("kind").cloned()) != Some(json!("ignore")))
            .filter(|r| {
                let state = if r.flags.get("encrypted").copied().unwrap_or(false) {
                    EncryptionState::Decrypted
                } else {
                    EncryptionState::None
                };
                self.ai_access(&r.id, state, false) == Access::Ok
            })
            .collect();
        rows.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        let ids: Vec<String> = rows.iter().take(500).map(|r| r.id.clone()).collect();
        let missing: Vec<&String> = ids.iter().filter(|m| !account.cache.has_body(m)).collect();
        Ok(json!({"ids": ids, "missing": missing, "tokens": ids.len() * BACKFILL_TOKENS}))
    }

    /// 只为资料读一封 →（这次动了几处）。
    fn notes_backfill(&self, mid: &str) -> AppResult<Value> {
        let account = self.account()?;
        let row = account.cache.summary(mid).ok_or_else(|| AppError::new(ErrorCode::AiMailUnavailable))?;
        self.ai_client()?;
        let (document, _) = self.ai_document(mid, false)?;
        let name = guard(&account.identity).1.clone();
        let seen = self.seen(&[&document.doc], &[], "");
        let about = About { projects: false, seen: Some(seen), attach_bodies: true, ..About::default() };
        let (mut refs, mut bodies) = (Vec::new(), Vec::new());
        let profile_text = self.about_text(&about, &mut refs, &mut bodies);
        let messages =
            hy_ai::material::with_profile(understand::notes_messages(&document.doc, &name, &row.date), &profile_text);
        let content = self.ai_call(&messages, understand::NOTES_TOKENS + 300, true)?;
        let changes = understand::parse_notes_only(&content)?;
        let before = self.recent_note_logs();
        if !changes.is_empty() {
            let sender = sender_of(&row);
            self.write_notes(mid, &changes, &sender, self.internal(&sender), &refs)?;
        }
        Ok(json!({"changed": self.recent_note_logs().saturating_sub(before)}))
    }

    fn recent_note_logs(&self) -> usize {
        notes::recent(&self.note_items(), 1.0, now()).len()
    }

    pub(crate) fn understand_ai_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !AI_METHODS.contains(&method) {
            return Ok(None);
        }
        let mid = match params.get("mid") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(v) => v.to_string(),
        };
        match method {
            "understandMail" => self.understand_mail(&mid),
            "notesBackfillPlan" => self.notes_backfill_plan(),
            _ => self.notes_backfill(&mid),
        }
        .map(Some)
    }
}

/// 这封邮件的 Message-ID（已在内存里时；不读网络）。
fn message_id(account: &crate::Account, mid: &str) -> String {
    account
        .mail
        .cached_document(mid)
        .and_then(|d| d.doc.headers.get("message-id").and_then(|v| v.first().cloned()))
        .map(|v| v.trim_matches(|c: char| c == '<' || c == '>' || c.is_whitespace()).to_owned())
        .unwrap_or_default()
}
