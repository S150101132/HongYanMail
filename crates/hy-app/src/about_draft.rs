//! 「关于我」初版（Me1）：先准备（收信线程：列已发、下载最近的已发正文和常联系同事的通讯录卡片，只读），
//! 再生成（AI 线程：一次调用，草稿不保存，用户逐条保存）。没配 AI 时只用通讯录。

use crate::{Account, App};
use hy_ai::profile::{self as draft, Directory, Material, Person, Sent};
use hy_core::error::{AppError, AppResult, ErrorCode, NETWORK};
use hy_mail::Row;
use hy_memory::profile::{self, Entry, GROUPS};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

/// 初版看已发文件夹的几页（每页 100），直到三个月前。
const SENT_PAGES: i64 = 5;

impl App {
    fn sent_folder(&self, account: &Account) -> String {
        account
            .mail
            .known_folders()
            .into_iter()
            .find(|f| f.role == Some(hy_core::model::FolderRole::Sent))
            .map_or_else(|| "3".to_owned(), |f| f.id)
    }

    fn sent_cutoff() -> f64 {
        hy_core::id::unix_now() - (draft::SENT_DAYS * 86400) as f64
    }

    /// 这台电脑上最近 SENT_DAYS 天我发出的邮件，新的在前。
    fn about_sent(&self, account: &Account) -> Vec<Row> {
        let cutoff = Self::sent_cutoff();
        let (rows, _) = account.cache.summaries(&self.sent_folder(account), 0, 1000, false);
        rows.into_iter().filter(|r| r.ts >= cutoff && !r.flags.get("draft").copied().unwrap_or(false)).collect()
    }

    /// 本机已有的通讯录卡片（没有就是空的）：AI 线程从不问服务器。
    fn cached_person(&self, account: &Account, email: &str) -> Map<String, Value> {
        let digest: String =
            Sha256::digest(email.to_lowercase().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let value: Value = account.cache.get(&format!("person:{}", &digest[..24])).unwrap_or(Value::Null);
        value.get("data").and_then(Value::as_object).filter(|d| d["found"] == true).cloned().unwrap_or_default()
    }

    /// 我写信最多的人（只算收件人），本机有通讯录卡片时带上。
    fn about_people(&self, account: &Account, rows: &[Row]) -> Vec<Person> {
        let own: Vec<String> = self.own(account).0.iter().map(|i| i.to_lowercase()).filter(|i| !i.is_empty()).collect();
        let mut counts: Vec<(String, usize, String)> = Vec::new();
        for r in rows {
            for p in hy_mail::view::people(&r.to) {
                let email = p.email.to_lowercase();
                if email.is_empty() || own.contains(&email) {
                    continue;
                }
                match counts.iter_mut().find(|c| c.0 == email) {
                    Some(c) => c.1 += 1,
                    None => counts.push((email, 1, p.name.clone())),
                }
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        counts
            .into_iter()
            .take(draft::PEOPLE)
            .map(|(email, count, name)| {
                let internal = self.internal(&email);
                let card = if internal { self.cached_person(account, &email) } else { Map::new() };
                let field = |k: &str| card.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                let name = Some(field("name")).filter(|n| !n.is_empty()).unwrap_or(name);
                Person { email, name, count, internal, dept: field("dept"), title: field("title") }
            })
            .collect()
    }

    /// 生成初版之前（收信线程）：列已发文件夹，下载最近 SENT_READ 封的正文，取我和常联系同事的通讯录卡片。
    /// 只读，不标记任何东西。→ 数量。
    fn about_prepare(&self) -> AppResult<Value> {
        let account = self.account()?;
        let (sent, cutoff) = (self.sent_folder(&account), Self::sent_cutoff());
        for page in 0..SENT_PAGES {
            let listed = account.mail.messages(&sent, page * 100, 100, false)?; // 服务器一页最多 100 封。
            let oldest = listed.rows.iter().map(|r| r.ts).fold(f64::INFINITY, f64::min);
            if !listed.more || listed.rows.is_empty() || oldest < cutoff {
                break;
            }
        }
        let rows = self.about_sent(&account);
        let mut failed = 0;
        for r in rows.iter().take(draft::SENT_READ) {
            if !account.cache.has_body(&r.id)
                && let Err(e) = account.mail.raw(&r.id)
            {
                if crate::online::REAUTH.contains(&e.code) || NETWORK.contains(&e.code) {
                    return Err(e);
                }
                failed += 1;
            }
        }
        let colleagues = self.about_people(&account, &rows).into_iter().filter(|p| p.internal).map(|p| p.email);
        for email in std::iter::once(account.username.clone()).chain(colleagues) {
            if let Err(e) = account.contacts.person(&email, false)
                && crate::online::REAUTH.contains(&e.code)
            {
                return Err(e);
            }
        }
        Ok(json!({"sent": rows.len(), "failed": failed}))
    }

    /// 生成初版（AI 线程）：参考资料（用户选的文件，读过不留）、通讯录、我发出的邮件、任务、项目名单、理解规则，一次调用。
    /// → {entries: 草稿（不保存）, used: 用了哪些}。没配 AI：只有通讯录。
    fn about_draft(&self, reference: Option<&Value>) -> AppResult<Value> {
        let memory = self.memory()?;
        let bad = || AppError::new(ErrorCode::ProfileReference);
        let reference = match reference {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) if s.chars().count() <= 1000 => s.as_str(),
            Some(_) => return Err(bad()),
        };
        let mut text = String::new();
        if !reference.is_empty() {
            let path = Path::new(reference);
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
            if !["md", "markdown", "txt"].contains(&ext.as_str()) {
                return Err(bad());
            }
            text = draft::reference_text(&std::fs::read(path).map_err(|_| bad())?)?;
        }
        let account = self.account()?;
        let me = self.cached_person(&account, &account.username);
        let field = |k: &str| me.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let display = crate::guard(&account.identity).1.clone();
        let manager = Some(field("manager")).filter(|m| !m.is_empty()).map(|m| format!("上级 {m}")).unwrap_or_default();
        let title: Vec<String> = [field("title"), manager].into_iter().filter(|v| !v.is_empty()).collect();
        let directory = Directory {
            name: Some(field("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| display.clone()),
            dept: field("dept"),
            title: title.join(" · "),
        };
        let has_directory = !directory.dept.is_empty() || !directory.title.is_empty();
        if let Err(e) = self.ai_client() {
            if e.code != ErrorCode::AiNotConfigured {
                return Err(e);
            }
            let line: Vec<&str> =
                [directory.dept.as_str(), directory.title.as_str()].into_iter().filter(|v| !v.is_empty()).collect();
            let line = line.join(" · ");
            let entries =
                if line.is_empty() { vec![] } else { vec![profile::entry("role", &line, "ai", "dir", "", "", "")?] };
            return Ok(json!({"entries": entries, "ai": false, "used": {"directory": !line.is_empty()}}));
        }
        let rows = self.about_sent(&account);
        let people = self.about_people(&account, &rows);
        let signature =
            hy_mime::html_to_text(self.prefs().get("signature").and_then(Value::as_str).unwrap_or_default());
        let (mut sent, mut skipped) = (Vec::new(), 0);
        for r in rows.iter().take(draft::SENT_READ) {
            let document = match self.ai_document(&r.id, false) {
                Ok((d, _)) => d,
                Err(e) => {
                    skipped += usize::from(e.code == ErrorCode::AiEncryptedConfirm);
                    continue;
                }
            };
            let body = hy_ai::writing::style_sample(&document.doc, &signature);
            if !body.is_empty() {
                let names: Vec<String> = hy_mail::view::people(&r.to)
                    .into_iter()
                    .map(|p| if p.name.is_empty() { p.email } else { p.name })
                    .collect();
                sent.push(Sent {
                    date: r.date.chars().take(10).collect(),
                    to: names.join("、").chars().take(80).collect(),
                    subject: r.subject.chars().take(120).collect(),
                    text: body,
                });
            }
        }
        let mut open = self.open_tasks();
        open.sort_by_key(|t| t.id);
        let tasks: Vec<(i64, String, String)> = open.into_iter().map(|t| (t.id, t.system, t.content)).collect();
        let kind = |k: &str| match k {
            "act" => "要我做",
            "know" => "知会",
            "ignore" => "可以忽略",
            _ => "",
        };
        let rules: Vec<(String, String)> = memory
            .rules()
            .iter()
            .map(|r| {
                let get = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default();
                let who = if get("sender").is_empty() { "任何发件人" } else { get("sender") };
                let keyword = if get("keyword").is_empty() {
                    String::new()
                } else {
                    format!("，主题含「{}」", get("keyword"))
                };
                (format!("{who}{keyword}"), kind(get("kind")).to_owned())
            })
            .collect();
        let items = self.profile_items()?;
        let title_of = |g: &str| GROUPS.iter().find(|x| x.0 == g).map_or("", |x| x.1).to_owned();
        let known: Vec<(String, String)> =
            profile::current(&items).into_iter().map(|e| (title_of(&e.group), e.text.clone())).collect();
        let projects: Vec<(String, String, String)> =
            self.projects().into_iter().map(|p| (p.name, p.role, p.parent)).collect();
        let material = draft::material(&Material {
            reference: &text,
            directory: Some(&directory),
            people: &people,
            sent: &sent,
            skipped,
            tasks: &tasks,
            projects: &projects,
            rules: &rules,
            known: &known,
        });
        let content = self.ai_call(&draft::build_messages(&display, &material), draft::DRAFT_TOKENS, true)?;
        let emails: Vec<String> = people.iter().map(|p| p.email.clone()).collect();
        let made = draft::parse(
            &content,
            &emails,
            |group, text, email, src| profile::entry(group, text, "ai", src, email, "", "").ok(),
            |a: &Entry, b: &Entry| a.group == b.group && a.text == b.text,
            |e: &Entry| e.group.as_str(),
        )?;
        let current = self.profile_items()?;
        let entries: Vec<Entry> = made
            .into_iter()
            .filter(|i| !current.iter().any(|e| e.group == i.group && profile::same(&e.text, &i.text)))
            .collect();
        Ok(json!({"entries": entries, "ai": true, "used": {"reference": !text.is_empty(), "directory": has_directory,
            "sent": sent.len(), "skipped": skipped, "people": people.len(), "tasks": tasks.len()}}))
    }

    pub(crate) fn about_draft_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        match method {
            "aboutPrepare" => self.about_prepare().map(Some),
            "aboutDraft" => self.about_draft(params.get("reference")).map(Some),
            _ => Ok(None),
        }
    }
}
