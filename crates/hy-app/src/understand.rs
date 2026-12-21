//! 理解层（R1–R3）：收到的邮件在后台读一次，留一张卡片（要我做 / 知会 / 可以忽略）。
//!
//! 页面像任务中心的自动更新那样推动：understandPending（快）→ understandFetch（下载，不标已读）→
//! understandMail（AI，每封一次）。用户改过的卡片理解层不再碰。

use crate::facts::UNDERSTAND_DAYS;
use crate::{App, Args};
use hy_core::consent::{Access, EncryptionState};
use hy_core::error::{AppError, AppResult, ErrorCode, NETWORK};
use hy_mail::cache::Row;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const UNDERSTAND_METHODS: [&str; 12] = [
    "understandStatus",
    "setUnderstand",
    "understandPending",
    "understandFetch",
    "understandCards",
    "understandView",
    "understandCorrect",
    "understandSetDone",
    "understandRules",
    "understandAddRule",
    "understandDeleteRule",
    "understandClear",
];
const SKIP_ROLES: [&str; 5] = ["sent", "drafts", "trash", "spam", "virus"];
const ROUND: usize = 10;
const RULE_LIMIT: usize = 300;
const CORRECTIONS_LIMIT: usize = 200;
const PROJECT: usize = 30;

/// 这次登录里理解层的状态：失败过的邮件（这次不再问）、旧卡片清理过没有。
#[derive(Debug, Default)]
pub(crate) struct Session {
    pub failed: HashMap<String, ErrorCode>,
    tidied: bool,
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::UnderstandInvalid)
}

fn text_of<'a>(card: &'a Value, key: &str) -> &'a str {
    card.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Python 的真值（卡片里的 sure / done 可能是别的类型）。
fn flag(card: &Value, key: &str) -> bool {
    match card.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(_) => true,
    }
}

/// 页面看到的卡片（事实进工作记忆，从那里显示）。
pub(crate) fn card_view(card: &Value) -> Value {
    let or = |k: &str, d: &str| {
        let t = text_of(card, k);
        if t.is_empty() { d.to_owned() } else { t.to_owned() }
    };
    let task = card.get("task").filter(|t| t.is_object());
    json!({"kind": card.get("kind").cloned().unwrap_or(Value::Null), "sure": flag(card, "sure"), "gist": or("gist", ""),
        "tag": or("tag", ""), "ask": or("ask", ""), "due": or("due", ""), "project": or("project", ""), "done": flag(card, "done"),
        "answered": or("answered", ""), "actor": or("actor", "ai"), "rule": flag(card, "rule"), "model": or("model", ""), "at": or("at", ""),
        "task": task.and_then(|t| t.get("id")).filter(|v| flag(&json!({"x": v}), "x")).cloned().unwrap_or(json!(0)),
        "why": task.map(|t| text_of(t, "why")).unwrap_or_default()})
}

/// 发件地址：fromEmail，没有时从 From 头取。
pub(crate) fn sender_of(row: &Row) -> String {
    if row.from_email.is_empty() {
        hy_core::address::parse_list(&row.from).into_iter().next().map(|m| m.address).unwrap_or_default()
    } else {
        row.from_email.clone()
    }
}

impl App {
    /// 理解层看的邮件：最近 30 天收到的，在收件箱和自建文件夹里（不含已发送、草稿、已删除、垃圾；不含共享邮箱）。
    pub(crate) fn understand_rows(&self) -> AppResult<Vec<Row>> {
        let account = self.account()?;
        let roles: HashMap<String, Option<&'static str>> =
            account.mail.known_folders().into_iter().map(|f| (f.id, f.role.map(|r| r.as_str()))).collect();
        let cutoff = hy_core::id::unix_now() - UNDERSTAND_DAYS * 86400.0;
        Ok(account.cache.matching(|r| {
            r.mailbox.is_none()
                && roles.get(&r.fid).is_some_and(|role| role.is_none_or(|x| !SKIP_ROLES.contains(&x)))
                && r.ts >= cutoff
                && !r.flags.get("draft").copied().unwrap_or(false)
                && !r.flags.get("scheduleDelivery").copied().unwrap_or(false)
        }))
    }

    fn session<T>(&self, f: impl FnOnce(&mut Session) -> T) -> AppResult<T> {
        let account = self.account()?;
        Ok(f(&mut crate::guard(&account.understood)))
    }

    pub(crate) fn understand_failed(&self, mid: &str, code: ErrorCode) {
        let _ = self.session(|s| s.failed.insert(mid.to_owned(), code));
    }

    pub(crate) fn understand_status(&self) -> AppResult<Value> {
        let mut counts = json!({"act": 0, "know": 0, "wait": 0});
        if let Some(memory) = self.understand_on() {
            let (mut act, mut know) = (0, 0);
            for row in self.understand_rows()? {
                let card = memory.card(&row.id).unwrap_or(Value::Null);
                match text_of(&card, "kind") {
                    "act" if flag(&card, "sure") && !flag(&card, "done") => act += 1,
                    "know" if !row.flags.get("read").copied().unwrap_or(false) => know += 1,
                    _ => {}
                }
            }
            counts = json!({"act": act, "know": know, "wait": self.followups()?.len()});
        }
        let account = self.account().ok();
        let memory = account.as_ref().map(|a| a.memory.clone());
        let usage: Value =
            memory.as_ref().and_then(|m| m.as_ref().ok()).and_then(|m| m.get("usage")).unwrap_or(Value::Null);
        let month = chrono::Local::now().format("%Y-%m").to_string();
        let mails =
            if usage["month"].as_str() == Some(month.as_str()) { usage["mails"].as_i64().unwrap_or(0) } else { 0 };
        let state =
            if account.is_some() { self.prefs().get("understand").cloned().unwrap_or(json!("")) } else { json!("") };
        let unavailable = match &memory {
            Some(Err(code)) => code.as_str(),
            _ => "",
        };
        let rules = memory.as_ref().and_then(|m| m.as_ref().ok()).map_or(0, |m| m.rules().len());
        let failed = self.session(|s| s.failed.len()).unwrap_or(0);
        Ok(json!({"state": state, "available": matches!(memory, Some(Ok(_))), "unavailableCode": unavailable,
            "encrypted": self.ai_encrypted(), "counts": counts, "rules": rules, "month": mails, "failed": failed}))
    }

    /// 下一轮：{ids（最新的在前，最多 10 封），missing（先要下载的），left（全部还没读的）}。
    /// 没允许的加密邮件、用户改过的、这次失败过的不算。
    fn understand_pending(&self) -> AppResult<Value> {
        let empty = json!({"ids": [], "missing": [], "left": 0});
        let Some(memory) = self.understand_on() else { return Ok(empty) };
        if self.usage.is_hidden("ai.understand") {
            return Ok(empty);
        }
        let account = self.account()?;
        if !self.session(|s| std::mem::replace(&mut s.tidied, true))? {
            let _ = memory.drop_cards(&|mid| account.cache.summary(mid).is_some());
        }
        let failed: Vec<String> = self.session(|s| s.failed.keys().cloned().collect())?;
        let mut rows: Vec<Row> = self
            .understand_rows()?
            .into_iter()
            .filter(|row| {
                let card = memory.card(&row.id).unwrap_or(Value::Null);
                let done = text_of(&card, "actor") == "user"
                    || flag(&card, "done")
                    || card.get("v").and_then(Value::as_u64) == Some(u64::from(hy_ai::understand::CARD_VERSION))
                    || failed.contains(&row.id);
                let state = if row.flags.get("encrypted").copied().unwrap_or(false) {
                    EncryptionState::Decrypted
                } else {
                    EncryptionState::None
                };
                !done && self.ai_access(&row.id, state, false) == Access::Ok
            })
            .collect();
        rows.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        let ids: Vec<String> = rows.iter().take(ROUND).map(|r| r.id.clone()).collect();
        let missing: Vec<&String> = ids.iter().filter(|m| !account.cache.has_body(m)).collect();
        Ok(json!({"ids": ids, "missing": missing, "left": rows.len()}))
    }

    /// 下载一轮的正文（从不标已读）→ 失败几封。要重新登录或断网时整轮停下。
    fn understand_fetch(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let ids = params.get("ids").and_then(Value::as_array).filter(|l| l.len() <= ROUND).ok_or_else(invalid)?;
        let ids: Vec<String> = ids.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect();
        let account = self.account()?;
        let results: Vec<(String, AppResult<Vec<u8>>)> = std::thread::scope(|scope| {
            let jobs: Vec<_> = ids
                .chunks(ids.len().div_ceil(4).max(1))
                .map(|chunk| {
                    let mail = account.mail.clone();
                    scope.spawn(move || chunk.iter().map(|m| (m.clone(), mail.raw(m))).collect::<Vec<_>>())
                })
                .collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
        });
        let mut failed = 0;
        for (mid, result) in results {
            if let Err(e) = result {
                if crate::online::REAUTH.contains(&e.code) || NETWORK.contains(&e.code) {
                    return Err(e);
                }
                self.understand_failed(&mid, e.code);
                failed += 1;
            }
        }
        Ok(json!(failed))
    }

    /// 要我做（有把握、没处理：按截止日，再按新旧）或知会（最新的在前）。行是缓存的摘要加卡片。
    pub(crate) fn understand_view(&self, kind: &str) -> AppResult<Value> {
        if !["act", "know"].contains(&kind) {
            return Err(invalid());
        }
        let Some(memory) = self.understand_on() else { return Ok(json!({"rows": [], "total": 0})) };
        let mut rows: Vec<(f64, Value, Value)> = Vec::new();
        for row in self.understand_rows()? {
            let Some(card) = memory.card(&row.id) else { continue };
            if text_of(&card, "kind") != kind || (kind == "act" && (flag(&card, "done") || !flag(&card, "sure"))) {
                continue;
            }
            let view = card_view(&card);
            let mut v = serde_json::to_value(&row).map_err(|_| invalid())?;
            v["card"] = view.clone();
            rows.push((row.ts, view, v));
        }
        if kind == "act" {
            rows.sort_by(|a, b| b.0.total_cmp(&a.0));
            let due = |c: &Value| c["due"].as_str().filter(|d| !d.is_empty()).unwrap_or("9999").to_owned();
            rows.sort_by_key(|r| due(&r.1));
            rows.sort_by_key(|r| r.1["answered"].as_str().is_some_and(|a| !a.is_empty())); // 已回复的排在还等我的后面。
        } else {
            rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        }
        let total = rows.len();
        Ok(json!({"rows": rows.into_iter().map(|r| r.2).collect::<Vec<_>>(), "total": total}))
    }

    /// 用户对一张卡片的改正；理解层不再读那封。
    fn understand_correct(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let memory = self.memory()?;
        let mid = match params.get("mid") {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        };
        let mut card = memory.card(&mid).ok_or_else(|| AppError::new(ErrorCode::UnderstandNotFound))?;
        let old_kind = text_of(&card, "kind").to_owned();
        if let Some(kind) = params.get("kind").filter(|v| !v.is_null()) {
            let kind = kind.as_str().filter(|k| hy_ai::understand::KINDS.contains(k)).ok_or_else(invalid)?;
            card["kind"] = json!(kind);
            card["sure"] = json!(true);
            card["actor"] = json!("user");
            if kind != "act" {
                card["ask"] = json!("");
                card["due"] = json!("");
            }
            let row = self.account()?.cache.summary(&mid);
            let sender = row.as_ref().map(sender_of).unwrap_or_default();
            let subject = row.map(|r| r.subject).unwrap_or_default();
            self.record_correction(&sender, &subject, &old_kind, kind);
        }
        if let Some(project) = params.get("project").filter(|v| !v.is_null()) {
            let project = project.as_str().filter(|p| p.chars().count() <= 200).ok_or_else(invalid)?;
            card["project"] = json!(
                project.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(PROJECT).collect::<String>()
            );
            card["actor"] = json!("user");
        }
        if let Some(done) = params.get("done").filter(|v| !v.is_null()) {
            card["done"] = json!(flag(&json!({"x": done}), "x"));
        }
        memory.put_card(&mid, &card)?;
        self.bump_feedback(&[("corrected", 1)]);
        Ok(card_view(&card))
    }

    /// 记下用户最近的改正（按发件人），以后理解同一发件人时作软提示。
    fn record_correction(&self, sender: &str, subject: &str, from: &str, to: &str) {
        let sender = sender.trim().to_lowercase();
        let Ok(memory) = self.memory() else { return };
        if sender.is_empty() || from.is_empty() || to.is_empty() || from == to {
            return;
        }
        let mut items: Vec<Value> = memory.get("corrections").unwrap_or_default();
        let subject: String = subject.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
        items.push(
            json!({"sender": sender.chars().take(200).collect::<String>(), "subject": subject, "from": from, "to": to,
            "at": hy_core::id::unix_now()}),
        );
        let skip = items.len().saturating_sub(CORRECTIONS_LIMIT);
        let _ = memory.set("corrections", &items[skip..]);
    }

    /// 全部标为已处理（和撤销）：ids 里要我做的卡片；返回改了的，撤销时正好放回这些。
    fn understand_set_done(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let ids = params.get("ids").and_then(Value::as_array).filter(|l| l.len() <= 1000).ok_or_else(invalid)?;
        let done = params.get("done").is_none_or(|d| flag(&json!({"x": d}), "x"));
        let memory = self.memory()?;
        let mut changed = Vec::new();
        for mid in ids.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)) {
            if let Some(mut card) = memory.card(&mid)
                && text_of(&card, "kind") == "act"
                && flag(&card, "done") != done
            {
                card["done"] = json!(done);
                memory.put_card(&mid, &card)?;
                changed.push(mid);
            }
        }
        Ok(json!({"changed": changed, "status": self.understand_status()?}))
    }

    fn understand_rules(&self) -> AppResult<Value> {
        let mut rules = self.memory()?.rules();
        rules.sort_by_key(|r| (text_of(r, "sender").to_owned(), text_of(r, "keyword").to_owned()));
        Ok(json!(rules))
    }

    /// 以后这样处理：从改正来的规则，马上套用到它命中的、用户没亲手改过的卡片。
    fn understand_add_rule(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let a = Args(params);
        let memory = self.memory()?;
        let mut rule = hy_ai::understand::new_rule(
            &a.str_or("sender", "")?,
            &a.str_or("keyword", "")?,
            &a.str_or("kind", "know")?,
        )?;
        let rules = memory.rules();
        let same = rules.iter().find(|r| text_of(r, "sender") == rule.sender && text_of(r, "keyword") == rule.keyword);
        if let Some(old) = same {
            rule.id = text_of(old, "id").to_owned();
        } else if rules.len() >= RULE_LIMIT {
            return Err(AppError::new(ErrorCode::UnderstandRuleLimit));
        }
        memory.put_rule(&serde_json::to_value(&rule).map_err(|_| invalid())?)?;
        let account = self.account()?;
        let mut changed = 0;
        for mid in memory.card_ids() {
            let (Some(row), Some(card)) = (account.cache.summary(&mid), memory.card(&mid)) else { continue };
            let matched =
                hy_ai::understand::rule_for(std::slice::from_ref(&rule), &sender_of(&row), &row.subject).is_some();
            if text_of(&card, "actor") != "user" && matched {
                memory.put_card(&mid, &apply_rule(card, &rule))?;
                changed += 1;
            }
        }
        Ok(json!({"rule": rule, "changed": changed}))
    }

    fn understand_inner(&self, method: &str, params: &Map<String, Value>) -> AppResult<Value> {
        match method {
            "understandStatus" => self.understand_status(),
            "setUnderstand" => {
                let state = params
                    .get("state")
                    .and_then(Value::as_str)
                    .filter(|s| ["on", "off"].contains(s))
                    .ok_or_else(invalid)?;
                self.memory()?;
                let mut values = Map::new();
                values.insert("understand".into(), json!(state));
                self.set_prefs(&values)?;
                self.understand_status()
            }
            "understandPending" => self.understand_pending(),
            "understandFetch" => self.understand_fetch(params),
            "understandCards" => {
                let ids =
                    params.get("ids").and_then(Value::as_array).filter(|l| l.len() <= 1000).ok_or_else(invalid)?;
                let mut found = Map::new();
                if let Some(memory) = self.understand_on() {
                    for mid in ids.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)) {
                        if let Some(card) = memory.card(&mid) {
                            found.insert(mid, card_view(&card));
                        }
                    }
                }
                Ok(Value::Object(found))
            }
            "understandView" => self.understand_view(params.get("kind").and_then(Value::as_str).unwrap_or("act")),
            "understandCorrect" => self.understand_correct(params),
            "understandSetDone" => self.understand_set_done(params),
            "understandRules" => self.understand_rules(),
            "understandAddRule" => self.understand_add_rule(params),
            "understandDeleteRule" => {
                let id = match params.get("rule_id") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => String::new(),
                };
                self.memory()?.delete_rule(&id)?;
                self.understand_rules()
            }
            "understandClear" => {
                // 清除这个账号的卡片、规则和计数；理解层开关不变。
                self.memory()?.clear()?;
                self.session(|s| s.failed.clear())?;
                self.understand_status()
            }
            _ => Err(invalid()),
        }
    }

    pub(crate) fn understand_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !UNDERSTAND_METHODS.contains(&method) {
            return Ok(None);
        }
        self.understand_inner(method, params).map(Some)
    }
}

/// 卡片套用规则（存着的卡片是 JSON，带版本、时间等别的键，原样保留）。
pub(crate) fn apply_rule(card: Value, rule: &hy_ai::understand::Rule) -> Value {
    let mut card = card;
    if text_of(&card, "actor") == "user" {
        return card;
    }
    let act = rule.kind == "act";
    card["kind"] = json!(rule.kind);
    card["sure"] = json!(true);
    card["rule"] = json!(rule.id);
    if !act {
        card["ask"] = json!("");
        card["due"] = json!("");
    }
    card
}
