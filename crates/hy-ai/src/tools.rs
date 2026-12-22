//! 问鸿雁和助理的工具：只读的检索、阅读、查人和任务中心，以及只生成计划的提议（卡片由用户执行）。
//!
//! 模型只看到短编号（邮件 M1、人 P1、任务 T12、组 G1、搜索 S1、资料 N1）、显示名和域名，从不看服务器编号或完整地址；
//! 编号在这里映射回去，给来源卡片和计划用。这里没有一个工具能发信、移动、删除或标记邮件。
//! 数据由应用层的 [`Backend`] 提供（ADR-0007）；工具说明来自原系统（prompts/tools.json）。

use crate::agent::{MailRef, TaskRef, ToolState, Tools};
use crate::guard::{Intent, has_user_intent, is_instruction_like};
use crate::material::{mail_text, who};
use chrono::{NaiveDate, NaiveDateTime};
use hy_core::consent::{Access, access};
use hy_core::i18n::pick;
use hy_core::say;
use hy_core::{AppError, AppResult, ErrorCode};
use hy_mime::MessageDocument;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex, MutexGuard};

pub const PAGE: usize = 20;
pub const READ_CHARS: usize = 4000;
pub const MAX_READS: usize = 5;
const SNIPPET: usize = 100;
const TASK_ROWS: usize = 40;
const TASK_VIEWS: [&str; 4] = ["open", "done", "canceled", "all"];
pub const PLANS_PER_QUESTION: usize = 3;
const LINK_CANDIDATES: usize = 5;
pub const MAIL_PLAN_LIMIT: usize = 200;
const MAIL_ACTIONS: [(&str, &str, &str); 6] = [
    ("read", "标为已读", "mark as read"),
    ("unread", "标为未读", "mark as unread"),
    ("flag", "加星标", "add star"),
    ("unflag", "取消星标", "remove star"),
    ("move", "移动", "move"),
    ("trash", "移到已删除", "move to Deleted"),
];
const MEMORY_ROWS: usize = 20;
pub const REMEMBER_GROUPS: [&str; 4] = ["role", "projects", "people", "ways"];
const REMEMBER_ITEMS: usize = 12;
const NOTE_READS: usize = 3;
const MAX_TASK_ACTIONS: usize = 10;

/// 原系统的工具说明和每个工具能做什么（read 立即执行、不改东西；card 只提议；write 只有 save_note）。
pub static SPECS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("prompts/tools.json")).unwrap_or_else(|e| panic!("{e}")));

/// 本机 MCP 可用的只读工具（X1）。
pub fn mcp_specs() -> Vec<Value> {
    let kinds = &SPECS["kinds"];
    group("mailbox").into_iter().chain(group("tasks")).filter(|s| kinds[name_of(s)] == "read").collect()
}

fn group(key: &str) -> Vec<Value> {
    match &SPECS[key] {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    }
}

fn name_of(spec: &Value) -> &str {
    spec["function"]["name"].as_str().unwrap_or_default()
}

/// Python `str(value or '')`。
fn s(v: &Value) -> String {
    match v {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(t) => t.clone(),
        Value::Bool(true) => "True".into(),
        Value::Number(n) if n.as_f64() == Some(0.0) => String::new(),
        other => other.to_string(),
    }
}

/// 空白压成一个空格，去掉两头，最多 `limit` 字。
pub fn clip(v: &Value, limit: usize) -> String {
    s(v).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

fn date16(v: &Value) -> String {
    s(v).chars().take(16).collect()
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn refs(v: &Value, take: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in list(v).iter().take(take) {
        let r = clip(r, 10).to_uppercase();
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

fn from_name(row: &Value) -> String {
    let given = s(&row["fromName"]);
    if given.is_empty() { who(&s(&row["from"]), 1).split('（').next().unwrap_or_default().to_owned() } else { given }
}

fn subject_or_none(v: &Value, limit: usize) -> String {
    let t = clip(v, limit);
    if t.is_empty() { pick("（无主题）", "(No subject)").into() } else { t }
}

/// 哪些可选的工具可用（每个问题由应用层定）。
#[derive(Clone, Copy, Debug, Default)]
pub struct Features {
    /// 任务中心工具（助理）。没有时只有邮件工具（问邮箱、MCP）。
    pub tasks: bool,
    pub archive: bool,
    pub pending: bool,
    pub plan: bool,
    pub drafting: bool,
    pub actions: bool,
    pub memory: bool,
    pub followups: bool,
    pub about: bool,
    pub notes: bool,
    pub save_note: bool,
}

/// 工具读写的东西（应用层实现）。行都是界面用的摘要行（id、subject、from、fromName、fromEmail、date、preview、flags、fid）。
pub trait Backend: Sync {
    /// 服务器搜索：{rows, total}。条件不被接受时 INVALID_SEARCH / INVALID_PAGE。
    fn search(&self, keywords: &str, offset: usize, limit: usize, filters: &Map<String, Value>) -> AppResult<Value>;
    /// 本地存档搜索（没有 folder 条件）。
    fn archive(&self, keywords: &str, offset: usize, limit: usize, filters: &Map<String, Value>) -> AppResult<Value>;
    fn read(&self, mid: &str) -> AppResult<MessageDocument>;
    /// 用户在设置里允许过一律发给 AI 的加密邮件。
    fn auto_allow(&self, mid: &str) -> bool;
    /// 附件里的文字：（名字，文字，是否截断）。
    fn attachment_texts(&self, doc: &MessageDocument, total: usize) -> Vec<(String, String, bool)>;
    /// 通讯录按姓名：[{name, email}]。
    fn match_people(&self, name: &str) -> AppResult<Vec<Value>>;
    /// {inbox, sent, trash, names: {fid: name}, targets: [{id, name, role}]}。
    fn folders(&self) -> Value;
    /// 任务中心字段加 overdue。
    fn tasks(&self, view: &str, query: &str) -> AppResult<Vec<Value>> {
        let _ = (view, query);
        Ok(Vec::new())
    }
    /// {task, events, links: [{mid, subject, date, row}], overdue}；没有时 TASK_NOT_FOUND。
    fn task(&self, id: i64) -> AppResult<Value> {
        let _ = id;
        Err(ErrorCode::TaskNotFound.into())
    }
    fn mine(&self, task: &Value) -> bool {
        let _ = task;
        false
    }
    /// 要我做：摘要行加 card。
    fn pending(&self) -> AppResult<Vec<Value>> {
        Ok(Vec::new())
    }
    /// 检查任务操作并预览：（规范后的操作，预览）。格式不对时 TASK_INVALID。
    fn plan(&self, actions: &Value) -> AppResult<(Vec<Value>, Vec<Value>)> {
        let _ = actions;
        Err(ErrorCode::TaskInvalid.into())
    }
    /// {rows: [摘要行 + mine、people], internal: [域名]}。
    fn thread(&self, task: i64) -> AppResult<Value> {
        let _ = task;
        Ok(json!({"rows": [], "internal": []}))
    }
    /// 收件人组（不含地址）：{id, name, count, to, cc, domains, external, overlap}。
    fn groups(&self, addresses: &[String]) -> AppResult<Vec<Value>> {
        let _ = addresses;
        Ok(Vec::new())
    }
    /// （名单里的项目名，[事实 + rows]）。
    fn memory(&self, project: &str, text: &str, history: bool) -> AppResult<(String, Vec<Value>)> {
        let _ = (project, text, history);
        Ok((String::new(), Vec::new()))
    }
    /// 在等别人：已发送的摘要行加 waiting、toNames。
    fn followups(&self) -> AppResult<Vec<Value>> {
        Ok(Vec::new())
    }
    /// 「关于用户」里的编号：A1 → （条目编号，文字）。
    fn about(&self) -> BTreeMap<String, (String, String)> {
        BTreeMap::new()
    }
    /// 一份资料的（标题，正文）。
    fn note(&self, id: &str) -> AppResult<(String, String)> {
        let _ = id;
        Err(ErrorCode::NoteInvalid.into())
    }
    /// 写资料：{note, title, logs, added, replaced, removed, created, dropped, full}。
    fn save_note(&self, change: &Value, refs: &BTreeMap<String, String>, by_ai: bool) -> AppResult<Value> {
        let _ = (change, refs, by_ai);
        Err(ErrorCode::NoteInvalid.into())
    }
    /// 本机现在的时间。
    fn now(&self) -> NaiveDateTime;
    /// 本机时间 → 毫秒时间戳。
    fn epoch_ms(&self, at: NaiveDateTime) -> i64;
}

/// 一段对话里攒下的编号和状态（应用层按对话保存；每个问题用它建一份 [`AssistantTools`]）。
#[derive(Debug, Default)]
pub struct Conversation {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    mails: BTreeMap<String, Value>,
    by_mid: BTreeMap<String, String>,
    people: Vec<(String, String)>,
    person_names: BTreeMap<String, String>,
    read_refs: Vec<String>,
    reading: BTreeSet<String>,
    encrypted: Vec<String>,
    allowed: BTreeSet<String>,
    tainted: bool,
    mail_tainted: bool,
    question: String,
    searches: Vec<(String, Value)>,
    tasks: BTreeMap<String, TaskRef>,
    plans: Vec<Value>,
    plan_count: usize,
    groups: Vec<(String, String)>,
    mail_task: BTreeMap<String, i64>,
    thread_people: BTreeMap<String, Vec<String>>,
    note_refs: BTreeMap<String, String>,
    notes_read: Vec<(String, String, String)>,
    notes_saved: Vec<Value>,
    failure: Option<AppError>,
}

type Outcome = (Value, Value);

fn out(result: Value, step: impl Into<String>) -> Outcome {
    (result, Value::String(step.into()))
}

fn error(message: impl Into<String>, step: impl Into<String>) -> Outcome {
    out(json!({"error": message.into()}), step)
}

/// 一段对话的工具：编号在对话里一直有效，阅读、加密名单和用户的允许每个问题重来。
pub struct AssistantTools<'a> {
    backend: &'a dyn Backend,
    features: Mutex<Features>,
    conversation: &'a Conversation,
}

impl std::fmt::Debug for AssistantTools<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssistantTools").finish_non_exhaustive()
    }
}

impl<'a> AssistantTools<'a> {
    pub fn new(backend: &'a dyn Backend, features: Features, conversation: &'a Conversation) -> Self {
        Self { backend, features: Mutex::new(features), conversation }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.conversation.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn features(&self) -> Features {
        *self.features.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 对话的下一个问题。`actions`：这次是否允许提议邮件操作（设置）。
    pub fn begin(&self, allowed: &[String], question: &str, features: Features) {
        *self.features.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = features;
        let mut i = self.lock();
        i.allowed = allowed.iter().cloned().collect();
        i.read_refs.clear();
        i.encrypted.clear();
        i.reading.clear();
        (i.tainted, i.mail_tainted, i.question) = (false, false, question.to_owned());
        i.plans.clear();
        i.notes_read.clear();
        i.notes_saved.clear();
        i.failure = None;
    }

    /// 这个问题的资料目录编号（N1 → 资料编号）。
    pub fn set_note_refs(&self, refs: BTreeMap<String, String>) {
        self.lock().note_refs = refs;
    }

    /// 工具遇到的意外错误（登录失效、网络），问题结束后交给界面。
    pub fn failure(&self) -> Option<AppError> {
        self.lock().failure.clone()
    }

    /// 计划的完整内容（给应用层保存，卡片执行时用）。
    pub fn plans(&self) -> Vec<Value> {
        self.lock().plans.clone()
    }

    /// 用户带进来的邮件（阅读窗格里开着的）→ 编号。
    pub fn add(&self, row: &Value) -> String {
        self.mail_ref(row)
    }

    /// 用户带进来的任务（任务页选中的）→ 编号。
    pub fn add_task(&self, task: &Value) -> String {
        let id = task["id"].as_i64().unwrap_or(0);
        let reference = format!("T{id}");
        let t = TaskRef {
            id,
            system: s(&task["system"]),
            content: s(&task["content"]),
            status: s(&task["status"]),
            due: s(&task["due"]),
        };
        self.lock().tasks.insert(reference.clone(), t);
        reference
    }

    fn mail_ref(&self, row: &Value) -> String {
        let mid = s(&row["id"]);
        let mut i = self.lock();
        let next = format!("M{}", i.by_mid.len() + 1);
        let reference = i.by_mid.entry(mid).or_insert(next).clone();
        i.mails.insert(reference.clone(), row.clone());
        reference
    }

    fn person(&self, p: &Value) -> Value {
        let email = s(&p["email"]);
        let name = s(&p["name"]);
        let mut i = self.lock();
        let reference = match i.people.iter().find(|(_, a)| *a == email) {
            Some((r, _)) => r.clone(),
            None => {
                let r = format!("P{}", i.people.len() + 1);
                i.people.push((r.clone(), email.clone()));
                r
            }
        };
        i.person_names.insert(email.clone(), name.clone());
        let shown = if name.is_empty() { email.split('@').next().unwrap_or_default().to_owned() } else { name };
        json!({"ref": reference, "name": shown, "domain": email.rsplit('@').next().unwrap_or_default()})
    }

    fn fail(&self, e: AppError, step: &str) -> Outcome {
        let mut i = self.lock();
        if i.failure.is_none() {
            i.failure = Some(e);
        }
        error("工具出错，请根据已有信息回答", say!("{step}（出错）", "{step} (failed)"))
    }

    fn sender(&self, value: &Value) -> Result<String, Value> {
        let value = clip(value, 100);
        if let Some((_, a)) = self.lock().people.iter().find(|(r, _)| *r == value) {
            return Ok(a.clone());
        }
        let wordish = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c));
        if value.contains('@') || wordish {
            return Ok(value);
        }
        let people = self.backend.match_people(&value).unwrap_or_default();
        let exact: Vec<&Value> = people.iter().filter(|p| s(&p["name"]) == value).collect();
        if exact.len() == 1 || people.len() == 1 {
            return Ok(s(&exact.first().copied().unwrap_or(&people[0])["email"]));
        }
        if people.is_empty() {
            return Err(json!({"error": format!("通讯录里没有找到「{value}」，可以把名字作为关键词搜索")}));
        }
        let ambiguous: Vec<Value> = people.iter().take(5).map(|p| self.person(p)).collect();
        Err(json!({"ambiguous": ambiguous, "note": "有多个同名或相近的人，请用编号作为 sender 重新搜索"}))
    }

    fn search_mail(&self, args: &Value) -> Outcome {
        let keywords = clip(&args["keywords"], 200);
        let (mut filters, mut conditions) = (Map::new(), Vec::<String>::new());
        if !s(&args["sender"]).is_empty() {
            match self.sender(&args["sender"]) {
                Ok(a) => {
                    filters.insert("from".into(), a.into());
                    conditions.push(say!("发件人 {}", "from {}", clip(&args["sender"], 40)));
                }
                Err(problem) => {
                    return out(problem, say!("查找发件人「{}」", "Look up sender “{}”", clip(&args["sender"], 40)));
                }
            }
        }
        for key in ["since", "until"] {
            let value = s(&args[key]).trim().to_owned();
            if value.is_empty() {
                continue;
            }
            let ok = value.len() == 10 && NaiveDate::parse_from_str(&value, "%Y-%m-%d").is_ok();
            if !ok {
                return error(format!("{key} 必须是 YYYY-MM-DD"), pick("日期格式无效", "Invalid date"));
            }
            filters.insert(key.into(), value.into());
        }
        let (since, until) = (filters.get("since").map(s), filters.get("until").map(s));
        match (&since, &until) {
            (Some(a), Some(b)) => conditions.push(say!("{a} 至 {b}", "{a} to {b}")),
            (Some(a), None) => conditions.push(say!("自 {a}", "since {a}")),
            (None, Some(b)) => conditions.push(say!("至 {b}", "until {b}")),
            _ => {}
        }
        let folders = self.backend.folders();
        let folder = args["folder"].as_str().unwrap_or("all");
        if ["inbox", "sent"].contains(&folder) && !s(&folders[folder]).is_empty() {
            filters.insert("folder".into(), folders[folder].clone());
            conditions.push(if folder == "inbox" { pick("收件箱", "Inbox") } else { pick("已发送", "Sent") }.into());
        }
        let page =
            args["page"].as_i64().filter(|p| (1..=10).contains(p) && args["page"].is_i64()).unwrap_or(1) as usize;
        let label = say!(
            "搜索{}{}",
            "Search{}{}",
            if keywords.is_empty() { String::new() } else { say!("「{keywords}」", " “{keywords}”") },
            if conditions.is_empty() {
                String::new()
            } else {
                say!("（{}）", " ({})", conditions.join(pick("，", ", ")))
            }
        );
        if keywords.is_empty() && filters.is_empty() {
            return error("需要关键词，或发件人、日期、文件夹中的至少一项", label);
        }
        let source = args["source"].as_str().filter(|x| ["server", "archive"].contains(x)).unwrap_or("all");
        let archive = self.features().archive;
        if source == "archive" && !archive {
            return error("没有设置本地存档，只能搜索服务器", label);
        }
        let offset = (page - 1) * PAGE;
        let empty = json!({"rows": [], "total": 0});
        let mut found = empty.clone();
        if source != "archive" {
            match self.backend.search(&keywords, offset, PAGE, &filters) {
                Ok(v) => found = v,
                Err(e) if matches!(e.code, ErrorCode::InvalidSearch | ErrorCode::InvalidPage) => {
                    if source == "server" || !archive {
                        return error("服务器不接受这组搜索条件，请换一种写法", label);
                    }
                }
                Err(e) => return self.fail(e, &label),
            }
        }
        let mut stored = empty;
        if source != "server" && archive && !filters.contains_key("folder") {
            match self.backend.archive(&keywords, offset, PAGE, &filters) {
                Ok(v) => stored = v,
                Err(e) => return self.fail(e, &label),
            }
        }
        let names = &folders["names"];
        let view = |r: &Value, archived: bool| {
            let fid = s(&r["fid"]);
            json!({"ref": self.mail_ref(r), "source": if archived { "本地存档" } else { "服务器" },
                "subject": subject_or_none(&r["subject"], 200), "from": who(&s(&r["from"]), 1), "date": date16(&r["date"]),
                "folder": if archived { "本地存档".to_owned() } else { s(&names[fid.as_str()]) },
                "attachment": r["flags"]["attached"].as_bool().unwrap_or(false), "snippet": clip(&r["preview"], SNIPPET)})
        };
        let rows: Vec<Value> = list(&found["rows"])
            .iter()
            .map(|r| view(r, false))
            .chain(list(&stored["rows"]).iter().map(|r| view(r, true)))
            .collect();
        let count = |v: &Value| v["total"].as_u64().unwrap_or(0) as usize;
        let (server_total, stored_total) = (count(&found), count(&stored));
        let total = server_total + stored_total;
        let more =
            offset + list(&found["rows"]).len() < server_total || offset + list(&stored["rows"]).len() < stored_total;
        let mut result = json!({"total": total, "page": page, "rows": rows, "more": more});
        if server_total > 0 {
            let entry = json!({"keywords": keywords, "filters": filters, "total": server_total, "label": label});
            let mut i = self.lock();
            let existing = i
                .searches
                .iter()
                .position(|(_, x)| x["keywords"] == entry["keywords"] && x["filters"] == entry["filters"]);
            let sref = match existing {
                Some(n) => {
                    i.searches[n].1 = entry;
                    i.searches[n].0.clone()
                }
                None => {
                    let r = format!("S{}", i.searches.len() + 1);
                    i.searches.push((r.clone(), entry));
                    r
                }
            };
            result["search"] = sref.into();
        }
        if total == 0 {
            let tail = if filters.contains_key("folder") { "；指定 folder 时不搜本地存档" } else { "" };
            result["hint"] = format!(
                "没有结果：每个词都必须出现。请减少关键词，或换成邮件里可能用的说法（多为英文，如 sign-off、UAT）{tail}"
            )
            .into();
        } else if stored_total > list(&stored["rows"]).len() || server_total > list(&found["rows"]).len() {
            result["hint"] = "结果较多，本页只是一部分：本地存档按相关度排列（主题、附件名命中在前），服务器按时间排列；可以加关键词缩小范围".into();
        }
        let where_ = if stored_total > 0 {
            say!("（其中本地存档 {stored_total} 封）", " ({stored_total} in the local archive)")
        } else {
            String::new()
        };
        out(result, say!("{label}：{total} 封{where_}", "{label}: {total} found{where_}"))
    }

    fn read_mail(&self, args: &Value) -> Outcome {
        let reference = clip(&args["ref"], 10).to_uppercase();
        let (row, label, allowed) = {
            let mut i = self.lock();
            let Some(row) = i.mails.get(&reference).cloned() else {
                return error(
                    format!("没有编号 {reference}，请先用 search_mail 搜索"),
                    say!("阅读 {reference}（编号无效）", "Read {reference} (unknown number)"),
                );
            };
            let label = say!("阅读 {reference}「{}」", "Read {reference} “{}”", clip(&row["subject"], 40));
            if i.read_refs.contains(&reference) || i.reading.contains(&reference) {
                return error(format!("{reference} 已经读过了"), label);
            }
            if i.read_refs.len() + i.reading.len() >= MAX_READS {
                return error(
                    format!("本次最多阅读 {MAX_READS} 封，请根据已有信息回答"),
                    say!("{label}（已达上限）", "{label} (limit reached)"),
                );
            }
            i.reading.insert(reference.clone());
            let allowed = i.allowed.contains(&s(&row["id"]));
            (row, label, allowed)
        };
        let mid = s(&row["id"]);
        let document = match self.backend.read(&mid) {
            Ok(d) => d,
            Err(e) => {
                self.lock().reading.remove(&reference);
                return self.fail(e, &label);
            }
        };
        {
            let mut i = self.lock();
            i.reading.remove(&reference);
            if access(document.encryption_state, allowed, || self.backend.auto_allow(&mid)) != Access::Ok {
                if !i.encrypted.contains(&reference) {
                    i.encrypted.push(reference.clone());
                }
                return out(
                    json!({"ref": reference, "encrypted": true, "note": "这是加密邮件，用户没有允许把正文发给 AI，不能阅读"}),
                    say!("{label}（加密，未读取）", "{label} (encrypted, not read)"),
                );
            }
            i.read_refs.push(reference.clone());
            (i.tainted, i.mail_tainted) = (true, true);
        }
        let header = |k: &str| document.headers.get(k).map(|v| v.join(", ")).unwrap_or_default();
        let (mut text, mut truncated) = mail_text(&document);
        if text.chars().count() > READ_CHARS {
            text = text.chars().take(READ_CHARS).collect::<String>() + "\n……（后面的内容已省略）";
            truncated = true;
        }
        let or = |a: String, b: String| if a.is_empty() { b } else { a };
        let date = or(s(&row["date"]), header("date"));
        let mut result = json!({"ref": reference, "subject": or(header("subject"), s(&row["subject"])),
            "from": who(&or(header("from"), s(&row["from"])), 1), "to": who(&header("to"), 10), "cc": who(&header("cc"), 10),
            "date": date.chars().take(16).collect::<String>(),
            "attachments": document.attachments.iter().take(20).map(|a| a.name.clone()).collect::<Vec<_>>(),
            "text": if text.is_empty() { "（没有正文）".to_owned() } else { text }, "truncated": truncated});
        let attached = self.backend.attachment_texts(&document, READ_CHARS);
        if !attached.is_empty() {
            result["attachmentText"] =
                attached.into_iter().map(|(n, t, cut)| json!({"name": n, "text": t, "truncated": cut})).collect();
        }
        out(result, label)
    }

    fn find_contact(&self, args: &Value) -> Outcome {
        let name = clip(&args["name"], 50);
        if name.is_empty() {
            return error("需要姓名", pick("查找联系人", "Look up contact"));
        }
        let people = match self.backend.match_people(&name) {
            Ok(p) => p,
            Err(e) => return self.fail(e, pick("查找联系人", "Look up contact")),
        };
        let people: Vec<Value> = people.iter().take(5).map(|p| self.person(p)).collect();
        let n = people.len();
        out(json!({"people": people}), say!("查找联系人「{name}」：{n} 人", "Look up contact “{name}”: {n} found"))
    }

    // ------------------------------------------------------------ 任务中心（W1）

    fn task_row(&self, t: &Value) -> Value {
        json!({"ref": self.add_task(t), "system": clip(&t["system"], 40), "content": clip(&t["content"], 80),
            "status": s(&t["status"]), "priority": s(&t["priority"]), "due": s(&t["due"]),
            "overdue": t["overdue"].as_bool().unwrap_or(false), "owner": clip(&t["owner"], 40), "next": clip(&t["next"], 80),
            "mine": self.backend.mine(t)})
    }

    fn list_tasks(&self, args: &Value) -> Outcome {
        let view = args["view"].as_str().filter(|v| TASK_VIEWS.contains(v)).unwrap_or("open");
        let query = clip(&args["query"], 100);
        let mine = args["mine"] == true;
        let label = say!(
            "查看任务{}{}{}",
            "List tasks{}{}{}",
            match view {
                "done" => pick("（已完成）", " (done)"),
                "canceled" => pick("（已取消）", " (cancelled)"),
                "all" => pick("（全部）", " (all)"),
                _ => "",
            },
            if query.is_empty() { String::new() } else { say!("「{query}」", " “{query}”") },
            if mine { pick("，只看我负责的", ", only mine") } else { "" }
        );
        let mut found = match self.backend.tasks(view, &query) {
            Ok(t) => t,
            Err(e) => return self.fail(e, &label),
        };
        found.retain(|t| !mine || self.backend.mine(t));
        found.sort_by_key(|t| {
            let due = s(&t["due"]);
            (t["overdue"] != true, due.is_empty(), due, t["id"].as_i64().unwrap_or(0))
        });
        let rows: Vec<Value> = found.iter().take(TASK_ROWS).map(|t| self.task_row(t)).collect();
        let mut result = json!({"total": found.len(), "rows": rows});
        if found.len() > TASK_ROWS {
            result["hint"] = format!("只列出前 {TASK_ROWS} 条，可以加关键词缩小范围").into();
        }
        let n = found.len();
        out(result, say!("{label}：{n} 条", "{label}: {n}"))
    }

    fn read_task(&self, args: &Value) -> Outcome {
        let reference = clip(&args["ref"], 10).to_uppercase();
        let number =
            reference.strip_prefix('T').filter(|n| (1..=5).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()));
        let Some(id) = number.and_then(|n| n.parse::<i64>().ok()) else {
            return error(
                "任务编号的格式是 T 加数字，如 T12",
                say!("读任务 {reference}（编号无效）", "Read task {reference} (unknown number)"),
            );
        };
        let d = match self.backend.task(id) {
            Ok(d) => d,
            Err(e) if e.code == ErrorCode::TaskNotFound => {
                return error(
                    format!("没有任务 {reference}"),
                    say!("读任务 {reference}（不存在）", "Read task {reference} (not found)"),
                );
            }
            Err(e) => return self.fail(e, &say!("读任务 {reference}", "Read task {reference}")),
        };
        let t = &d["task"];
        self.add_task(t);
        self.lock().tainted = true;
        let fields: Map<String, Value> = t
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, v)| !["id", "history"].contains(&k.as_str()) && !s(v).trim().is_empty())
            .map(|(k, v)| (k.clone(), clip(v, 600).into()))
            .collect();
        let events: Vec<Value> = list(&d["events"])
            .iter()
            .filter(|e| !s(&e["text"]).is_empty() || !s(&e["note"]).is_empty())
            .take(5)
            .map(|e| {
                let date = if s(&e["date"]).is_empty() { s(&e["at"]) } else { s(&e["date"]) };
                let text = if s(&e["text"]).is_empty() { &e["note"] } else { &e["text"] };
                json!({"date": date.chars().take(10).collect::<String>(), "kind": s(&e["kind"]), "text": clip(text, 300)})
            })
            .collect();
        let mut mails = Vec::new();
        for link in list(&d["links"]).iter().take(10) {
            let row = if link["row"].is_object() {
                link["row"].clone()
            } else {
                json!({"id": link["mid"], "subject": link["subject"], "date": link["date"], "from": ""})
            };
            if !s(&row["id"]).is_empty() {
                mails.push(json!({"ref": self.mail_ref(&row), "subject": subject_or_none(&row["subject"], 120),
                    "from": who(&s(&row["from"]), 1), "date": date16(&row["date"])}));
            }
        }
        out(
            json!({"ref": reference, "fields": fields, "overdue": d["overdue"].as_bool().unwrap_or(false),
                "mine": self.backend.mine(t), "progress": events, "mails": mails}),
            say!("读任务 {reference}「{}」", "Read task {reference} “{}”", clip(&t["content"], 30)),
        )
    }

    fn pending_mail(&self) -> Outcome {
        let rows = match self.backend.pending() {
            Ok(r) => r,
            Err(e) => return self.fail(e, pick("要我做", "For me")),
        };
        let shown: Vec<Value> = rows
            .iter()
            .take(30)
            .map(|r| {
                let c = &r["card"];
                json!({"ref": self.mail_ref(r), "subject": subject_or_none(&r["subject"], 120), "from": who(&s(&r["from"]), 1),
                    "date": date16(&r["date"]), "ask": clip(&c["ask"], 120), "gist": clip(&c["gist"], 120), "due": s(&c["due"]),
                    "project": clip(&c["project"], 40)})
            })
            .collect();
        let n = rows.len();
        out(json!({"total": n, "rows": shown}), say!("要我做：{n} 封", "For me: {n}"))
    }

    fn memory_search(&self, args: &Value) -> Outcome {
        let (project, text) = (clip(&args["project"], 30), clip(&args["text"], 100));
        let (name, facts) = match self.backend.memory(&project, &text, args["history"] == true) {
            Ok(f) => f,
            Err(e) => return self.fail(e, pick("查工作记忆", "Look up work memory")),
        };
        if !project.is_empty() && name.is_empty() {
            return out(
                json!({"error": format!("项目名单里没有「{project}」，可以不填项目只用关键词查"), "total": 0}),
                say!("查工作记忆「{project}」：不在名单里", "Look up work memory “{project}”: not in the list"),
            );
        }
        let rows: Vec<Value> = facts
            .iter()
            .take(MEMORY_ROWS)
            .map(|f| {
                let mut row = json!({"project": f["project"], "type": f["type"], "text": f["text"], "date": f["date"]});
                let state = s(&f["state"]);
                if state != "current" {
                    row["state"] = if state == "superseded" { "已被取代" } else { "待确认" }.into();
                }
                row["sources"] = list(&f["rows"]).iter().take(3).map(|r| Value::String(self.mail_ref(r))).collect();
                row
            })
            .collect();
        let label = say!(
            "查工作记忆{}{}",
            "Look up work memory{}{}",
            if name.is_empty() { String::new() } else { say!("「{name}」", " “{name}”") },
            if text.is_empty() { String::new() } else { say!("「{text}」", " “{text}”") }
        );
        let n = facts.len();
        out(json!({"total": n, "facts": rows}), say!("{label}：{n} 条", "{label}: {n}"))
    }

    fn followups(&self) -> Outcome {
        let rows = match self.backend.followups() {
            Ok(r) => r,
            Err(e) => return self.fail(e, pick("在等别人", "Waiting for others")),
        };
        let shown: Vec<Value> = rows
            .iter()
            .take(20)
            .map(|r| {
                json!({"ref": self.mail_ref(r), "subject": subject_or_none(&r["subject"], 120), "to": clip(&r["toNames"], 120),
                    "date": date16(&r["date"]), "waiting_days": r["waiting"].as_i64().unwrap_or(0)})
            })
            .collect();
        let n = rows.len();
        out(json!({"total": n, "rows": shown}), say!("在等别人：{n} 封", "Waiting for others: {n}"))
    }

    fn new_plan(&self, kind: &str, summary: &Value, data: Value) -> Option<String> {
        let mut i = self.lock();
        if i.plans.len() >= PLANS_PER_QUESTION {
            return None;
        }
        i.plan_count += 1;
        let reference = format!("P{}", i.plan_count);
        let mut plan = json!({"ref": reference, "kind": kind, "summary": clip(summary, 120), "actions": []});
        if let (Some(p), Value::Object(d)) = (plan.as_object_mut(), data) {
            p.extend(d);
        }
        i.plans.push(plan);
        Some(reference)
    }

    fn too_many_plans(step: &str) -> Outcome {
        error(
            format!("一次回答最多提出 {PLANS_PER_QUESTION} 个计划"),
            say!("{step}（已达上限）", "{step} (limit reached)"),
        )
    }

    fn task_ref(&self, value: &Value) -> Option<String> {
        let r = clip(value, 10).to_uppercase();
        let r = if !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()) { format!("T{r}") } else { r };
        self.lock().tasks.contains_key(&r).then_some(r)
    }

    fn plan_tasks(&self, args: &Value) -> Outcome {
        let items = list(&args["actions"]);
        if items.is_empty() || items.len() > MAX_TASK_ACTIONS || !args["actions"].is_array() {
            return error(
                format!("actions 需要 1–{MAX_TASK_ACTIONS} 项操作"),
                pick("拟定任务操作（参数无效）", "Plan task actions (invalid)"),
            );
        }
        if self.lock().plans.len() >= PLANS_PER_QUESTION {
            return error(
                format!("一次回答最多提出 {PLANS_PER_QUESTION} 个计划，请把操作合并到一个计划里"),
                pick("拟定任务操作（已达上限）", "Plan task actions (limit reached)"),
            );
        }
        let (mut actions, mut seen) = (Vec::new(), BTreeSet::new());
        for item in items {
            let Some(object) = item.as_object() else {
                return error("每项操作必须是对象", pick("拟定任务操作（参数无效）", "Plan task actions (invalid)"));
            };
            let mut action: Map<String, Value> = object
                .iter()
                .filter(|(k, _)| !["task", "id", "mails"].contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if item["op"] != "create" {
                let given = if s(&item["task"]).is_empty() { &item["id"] } else { &item["task"] };
                let r = clip(given, 10).to_uppercase();
                let r = if !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()) { format!("T{r}") } else { r };
                if !self.lock().tasks.contains_key(&r) {
                    let shown = if r.is_empty() { "（没有编号）" } else { r.as_str() };
                    return error(
                        format!(
                            "任务 {shown} 没有在这次对话中查到。请先用 list_tasks 或 read_task 找到它；有两条以上可能时先问用户"
                        ),
                        say!(
                            "拟定任务操作（{}未知）",
                            "Plan task actions ({} unknown)",
                            if r.is_empty() { pick("编号", "number") } else { r.as_str() }
                        ),
                    );
                }
                if !seen.insert(r.clone()) {
                    return error(
                        format!("{r} 在计划里出现了两次，请合并成一项"),
                        pick("拟定任务操作（编号重复）", "Plan task actions (duplicate number)"),
                    );
                }
                action.insert("id".into(), r[1..].parse::<i64>().unwrap_or(0).into());
            }
            actions.push(Value::Object(action));
        }
        let (actions, preview) = match self.backend.plan(&Value::Array(actions)) {
            Ok(x) => x,
            Err(e) if e.code == ErrorCode::TaskInvalid => {
                return error(
                    "操作的格式不对，请按工具说明重写",
                    pick("拟定任务操作（参数无效）", "Plan task actions (invalid)"),
                );
            }
            Err(e) => {
                return error(
                    format!("任务中心还不能修改（{}），请告诉用户先在任务中心完成导入", e.code.as_str()),
                    pick("拟定任务操作（任务中心不可用）", "Plan task actions (task center not available)"),
                );
            }
        };
        if actions.len() < items.len() {
            return error(
                "op 只能是 progress、update、complete、cancel、reopen、create",
                pick("拟定任务操作（参数无效）", "Plan task actions (invalid)"),
            );
        }
        let Some(reference) = self.new_plan("tasks", &args["summary"], json!({"actions": actions, "preview": preview}))
        else {
            return Self::too_many_plans(pick("拟定任务操作", "Plan task actions"));
        };
        let rows: Vec<Value> = preview
            .iter()
            .map(|p| {
                let mut changed: Vec<String> = match &p["changes"] {
                    Value::Array(a) => a.iter().map(s).collect(),
                    Value::Object(o) => o.keys().cloned().collect(),
                    _ => Vec::new(),
                };
                changed.sort();
                let has_changes = !changed.is_empty();
                let failed = !s(&p["error"]).is_empty();
                let op = s(&p["op"]);
                let id = p["id"].as_i64().unwrap_or(0);
                let mut row = json!({"op": op, "task": if id != 0 && op != "create" { format!("T{id}") } else { String::new() },
                    "ok": !failed && has_changes, "changes": changed});
                if failed {
                    let message = s(&p["message"]);
                    row["problem"] = if message.is_empty() { p["error"].clone() } else { message.into() };
                } else if !has_changes {
                    row["problem"] = "没有需要修改的内容".into();
                }
                row
            })
            .collect();
        let ready = rows.iter().filter(|r| r["ok"] == true).count();
        let note = if ready > 0 {
            "计划已作为预览卡片显示在你的回答下面，用户点「执行」后才会写入。回答里简短说明计划，请用户确认；不要说已经改好了。"
        } else {
            "这个计划没有可以执行的操作：在回答里说明原因，需要时向用户补问。"
        };
        let left = rows.len() - ready;
        let step = say!(
            "拟定任务操作：{ready} 项待确认{}",
            "Plan task actions: {ready} to confirm{}",
            if left > 0 { say!("，{left} 项不能执行", ", {left} can't be run") } else { String::new() }
        );
        out(json!({"plan": reference, "items": rows, "note": note}), step)
    }

    fn points(value: &Value) -> Vec<String> {
        list(value).iter().take(8).filter(|x| x.is_string()).map(|x| clip(x, 120)).filter(|p| !p.is_empty()).collect()
    }

    fn task_thread(&self, args: &Value) -> Outcome {
        let Some(reference) = self.task_ref(&args["task"]) else {
            return error(
                "任务编号没有在这次对话中查到，请先用 list_tasks 或 read_task",
                pick("查看任务会话（编号未知）", "Open the task's conversation (unknown number)"),
            );
        };
        let id: i64 = reference[1..].parse().unwrap_or(0);
        let label = say!("查看 {reference} 的邮件会话", "Open the conversation of {reference}");
        let found = match self.backend.thread(id) {
            Ok(f) => f,
            Err(e) => return self.fail(e, &label),
        };
        let rows = list(&found["rows"]);
        let internal: Vec<String> = list(&found["internal"]).iter().map(|d| s(d).to_lowercase()).collect();
        if rows.is_empty() {
            let hint = format!(
                "这条任务没有关联邮件（或关联的邮件不在本机缓存里）。按任务内容用 search_mail 搜索，挑最多 {LINK_CANDIDATES} 封最可能相关的调用 suggest_links，请用户勾选后关联；没找到就告诉用户。"
            );
            return out(
                json!({"task": reference, "mails": [], "hint": hint}),
                say!("{label}：没有关联邮件", "{label}: no linked mail"),
            );
        }
        let mut mails = Vec::new();
        for r in rows {
            let m = self.mail_ref(r);
            self.lock().mail_task.insert(m.clone(), id);
            mails
                .push(json!({"ref": m, "subject": subject_or_none(&r["subject"], 120), "from": who(&s(&r["from"]), 1),
                "date": date16(&r["date"]), "mine": r["mine"].as_bool().unwrap_or(false)}));
        }
        let last_other = mails.iter().rposition(|m| m["mine"] != true);
        let replied = last_other.is_some_and(|n| mails[n + 1..].iter().any(|m| m["mine"] == true));
        let (mut people, mut seen) = (Vec::new(), BTreeSet::new());
        for r in rows {
            for p in list(&r["people"]) {
                let email = s(&p["email"]);
                if !seen.insert(email.to_lowercase()) {
                    continue;
                }
                let domain = email.rsplit('@').next().unwrap_or_default().to_lowercase();
                if !internal.contains(&domain) {
                    people.push(self.person(p));
                }
            }
        }
        self.lock().thread_people.insert(reference.clone(), seen.into_iter().collect());
        people.truncate(10);
        let n = mails.len();
        let last = mails[n - 1]["ref"].clone();
        let last_from_other = last_other.map_or(Value::Null, |i| mails[i]["ref"].clone());
        out(
            json!({"task": reference, "mails": mails, "last": last, "last_from_other": last_from_other,
                "replied_after_it": replied, "external_contacts": people}),
            say!("{label}：{n} 封", "{label}: {n}"),
        )
    }

    fn list_groups(&self, args: &Value) -> Outcome {
        let reference = if s(&args["task"]).is_empty() { None } else { self.task_ref(&args["task"]) };
        let people = reference.as_ref().and_then(|r| self.lock().thread_people.get(r).cloned()).unwrap_or_default();
        let groups = match self.backend.groups(&people) {
            Ok(g) => g,
            Err(e) => return self.fail(e, pick("查看收件人组", "List recipient groups")),
        };
        let mut shown = Vec::new();
        for g in groups.iter().take(30) {
            let id = s(&g["id"]);
            let gref = {
                let mut i = self.lock();
                match i.groups.iter().find(|(_, x)| *x == id) {
                    Some((r, _)) => r.clone(),
                    None => {
                        let r = format!("G{}", i.groups.len() + 1);
                        i.groups.push((r.clone(), id));
                        r
                    }
                }
            };
            let mut row = json!({"ref": gref, "name": clip(&g["name"], 40), "count": g["count"], "to": g["to"], "cc": g["cc"],
                "domains": g["domains"], "external": g["external"]});
            if reference.is_some() {
                row["overlap"] = g["overlap"].clone();
            }
            shown.push(row);
        }
        let n = shown.len();
        out(json!({"groups": shown}), say!("查看收件人组：{n} 个", "List recipient groups: {n}"))
    }

    fn group(&self, value: &Value) -> Result<String, Value> {
        if s(value).is_empty() {
            return Ok(String::new());
        }
        let gref = clip(value, 10).to_uppercase();
        self.lock().groups.iter().find(|(r, _)| *r == gref).map(|(_, id)| id.clone()).ok_or_else(|| {
            json!({"error": format!("没有收件人组 {gref}，请先用 list_groups 查到组编号；组名找不到或不唯一时问用户")})
        })
    }

    fn draft_task(&self, args: &Value, mail: Option<&str>) -> i64 {
        let reference = if s(&args["task"]).is_empty() { None } else { self.task_ref(&args["task"]) };
        match reference {
            Some(r) => r[1..].parse().unwrap_or(0),
            None => mail.and_then(|m| self.lock().mail_task.get(m).copied()).unwrap_or(0),
        }
    }

    /// 草稿上的定时（本机时间，5 分钟之后、一年之内）→ 毫秒时间戳。
    fn send_at(&self, value: &Value) -> Result<Option<i64>, Value> {
        let value = clip(value, 20);
        if value.is_empty() {
            return Ok(None);
        }
        let Ok(at) = NaiveDateTime::parse_from_str(&value, "%Y-%m-%d %H:%M") else {
            return Err(json!({"error": "send_at 的格式是 YYYY-MM-DD HH:MM"}));
        };
        let ahead = (at - self.backend.now()).num_seconds();
        if !(300..=366 * 86400).contains(&ahead) {
            return Err(json!({"error": "定时发送的时间要在 5 分钟之后、一年之内；时间已过就问用户"}));
        }
        Ok(Some(self.backend.epoch_ms(at)))
    }

    fn draft_reply(&self, args: &Value) -> Outcome {
        let mref = clip(&args["mail"], 10).to_uppercase();
        let Some(row) = self.lock().mails.get(&mref).cloned() else {
            return error(
                format!("没有邮件编号 {mref}，请先用 task_thread 或 search_mail 找到要回复的邮件"),
                pick("起草回复（编号无效）", "Draft a reply (unknown number)"),
            );
        };
        let group = match self.group(&args["group"]) {
            Ok(g) => g,
            Err(p) => return out(p, pick("起草回复（收件人组未知）", "Draft a reply (unknown recipient group)")),
        };
        let (purpose, points) = (clip(&args["purpose"], 100), Self::points(&args["points"]));
        if purpose.is_empty() {
            return error("需要 purpose（目的）", pick("起草回复（参数无效）", "Draft a reply (invalid)"));
        }
        let at = match self.send_at(&args["send_at"]) {
            Ok(a) => a,
            Err(p) => return out(p, pick("起草回复（定时无效）", "Draft a reply (invalid send time)")),
        };
        let task = self.draft_task(args, Some(&mref));
        let people = if task != 0 {
            self.lock().thread_people.get(&format!("T{task}")).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let sender = s(&row["fromEmail"]);
        let subject = s(&row["subject"]);
        let summary = say!("回复《{}》", "Reply to “{}”", subject_or_none(&row["subject"], 40));
        let data = json!({"reply": true, "mid": row["id"], "mode": if args["all"] == true { "reply_all" } else { "reply" },
            "group": group, "task": task, "people": people, "subject": subject, "purpose": purpose, "points": points,
            "scheduleAt": at, "mail": {"ref": mref, "subject": if subject.is_empty() { pick("（无主题）", "(No subject)").to_owned() } else { subject.clone() },
                "fromName": from_name(&row), "domain": sender.rsplit('@').next().unwrap_or_default(), "date": date16(&row["date"])}});
        let Some(plan) = self.new_plan("draft", &Value::String(summary), data) else {
            return Self::too_many_plans(pick("起草回复", "Draft a reply"));
        };
        out(
            json!({"plan": plan, "note": "起草计划已作为卡片显示，用户可以改要点和收件人（含收件人组），点「起草」后才打开写信窗口，由用户自己发送。回答里一两句话说明，不要说已经写好或发出。"}),
            say!(
                "拟定回复：{mref}{}",
                "Plan a reply: {mref}{}",
                if group.is_empty() { "" } else { pick("（收件人组）", " (recipient group)") }
            ),
        )
    }

    fn draft_new(&self, args: &Value) -> Outcome {
        let to = refs(&args["to"], 10);
        let people = self.lock().people.clone();
        let unknown: Vec<&String> = to.iter().filter(|r| !people.iter().any(|(p, _)| p == *r)).collect();
        if !unknown.is_empty() {
            let shown: Vec<&str> = unknown.iter().map(|r| r.as_str()).collect();
            return error(
                format!("联系人编号 {} 无效：收件人只能用 task_thread 或 find_contact 返回的编号", shown.join("、")),
                pick("起草新邮件（收件人无效）", "Draft a new message (unknown recipient)"),
            );
        }
        let group = match self.group(&args["group"]) {
            Ok(g) => g,
            Err(p) => {
                return out(p, pick("起草新邮件（收件人组未知）", "Draft a new message (unknown recipient group)"));
            }
        };
        let (subject, purpose) = (clip(&args["subject"], 200), clip(&args["purpose"], 100));
        if to.is_empty() && group.is_empty() {
            return error(
                "to 和 group 至少要有一个",
                pick("起草新邮件（没有收件人）", "Draft a new message (no recipient)"),
            );
        }
        if subject.is_empty() || purpose.is_empty() {
            return error("需要 subject 和 purpose", pick("起草新邮件（参数无效）", "Draft a new message (invalid)"));
        }
        let at = match self.send_at(&args["send_at"]) {
            Ok(a) => a,
            Err(p) => return out(p, pick("起草新邮件（定时无效）", "Draft a new message (invalid send time)")),
        };
        let task = self.draft_task(args, None);
        let (contacts, thread) = {
            let i = self.lock();
            let contacts: Vec<Value> = to
                .iter()
                .filter_map(|r| people.iter().find(|(p, _)| p == r))
                .map(|(_, email)| json!({"name": i.person_names.get(email).cloned().unwrap_or_default(), "email": email}))
                .collect();
            (contacts, i.thread_people.get(&format!("T{task}")).cloned().unwrap_or_default())
        };
        let data = json!({"reply": false, "contacts": contacts, "group": group, "task": task, "people": thread,
            "subject": subject, "purpose": purpose, "points": Self::points(&args["points"]), "scheduleAt": at});
        let Some(plan) =
            self.new_plan("draft", &Value::String(say!("新邮件《{subject}》", "New message “{subject}”")), data)
        else {
            return Self::too_many_plans(pick("起草新邮件", "Draft a new message"));
        };
        out(
            json!({"plan": plan, "note": "起草计划已作为卡片显示，用户勾选收件人后点「起草」才打开写信窗口，由用户自己发送。不要说已经写好或发出。"}),
            say!("拟定新邮件《{}》", "Plan a new message “{}”", clip(&Value::String(subject), 30)),
        )
    }

    fn suggest_links(&self, args: &Value) -> Outcome {
        let Some(reference) = self.task_ref(&args["task"]) else {
            return error(
                "任务编号没有在这次对话中查到，请先用 list_tasks 或 read_task",
                pick("提议关联邮件（编号未知）", "Suggest mail to link (unknown number)"),
            );
        };
        let given = refs(&args["mails"], usize::MAX);
        let known = self.lock().mails.clone();
        let unknown: Vec<&str> = given.iter().filter(|r| !known.contains_key(*r)).map(String::as_str).collect();
        if given.is_empty() || given.len() > LINK_CANDIDATES || !unknown.is_empty() {
            let tail = if unknown.is_empty() { String::new() } else { format!("；{} 无效", unknown.join("、")) };
            return error(
                format!("mails 需要 1–{LINK_CANDIDATES} 个 search_mail 返回过的邮件编号{tail}"),
                pick("提议关联邮件（参数无效）", "Suggest mail to link (invalid)"),
            );
        }
        let mails: Vec<Value> = given
            .iter()
            .map(|r| {
                let m = &known[r];
                json!({"ref": r, "mid": m["id"], "subject": if s(&m["subject"]).is_empty() { pick("（无主题）", "(No subject)").to_owned() } else { s(&m["subject"]) },
                    "fromName": from_name(m), "date": date16(&m["date"])})
            })
            .collect();
        let id: i64 = reference[1..].parse().unwrap_or(0);
        let n = mails.len();
        let Some(plan) = self.new_plan(
            "link",
            &Value::String(say!("给 #{id} 关联邮件", "Link mail to #{id}")),
            json!({"task": id, "mails": mails}),
        ) else {
            return Self::too_many_plans(pick("提议关联邮件", "Suggest mail to link"));
        };
        out(
            json!({"plan": plan, "note": "候选已作为卡片显示，用户勾选后点「关联」才关联。回答里一两句话说明，不要说已经关联；关联之前不要起草回复。"}),
            say!("提议关联邮件：{n} 封候选", "Suggest mail to link: {n}"),
        )
    }

    fn mail_rows(&self, args: &Value) -> Result<Vec<Value>, Value> {
        let given = refs(&args["mails"], MAIL_PLAN_LIMIT + 1);
        let sref = clip(&args["search"], 10).to_uppercase();
        if given.is_empty() == sref.is_empty() {
            return Err(json!({"error": "mails 和 search 必须给一个，且只给一个"}));
        }
        if !given.is_empty() {
            let known = self.lock().mails.clone();
            let unknown: Vec<&str> =
                given.iter().filter(|r| !known.contains_key(*r)).take(5).map(String::as_str).collect();
            if !unknown.is_empty() {
                return Err(
                    json!({"error": format!("邮件编号 {} 无效：只能用这次对话里工具返回过的编号", unknown.join("、"))}),
                );
            }
            if given.len() > MAIL_PLAN_LIMIT {
                return Err(json!({"error": format!("一次最多 {MAIL_PLAN_LIMIT} 封")}));
            }
            return Ok(given.iter().map(|r| known[r].clone()).collect());
        }
        let Some(search) = self.lock().searches.iter().find(|(r, _)| *r == sref).map(|(_, x)| x.clone()) else {
            return Err(json!({"error": format!("没有搜索 {sref}：先用 search_mail 搜索，再用它返回的 search 编号")}));
        };
        let total = search["total"].as_u64().unwrap_or(0) as usize;
        if total > MAIL_PLAN_LIMIT {
            return Err(json!({"error": format!(
                "{sref} 有 {total} 封，一次最多 {MAIL_PLAN_LIMIT} 封：请加关键词、发件人或日期缩小范围，或请用户在列表里操作"
            )}));
        }
        let (keywords, filters) = (s(&search["keywords"]), search["filters"].as_object().cloned().unwrap_or_default());
        let mut rows: Vec<Value> = Vec::new();
        while rows.len() < total {
            let page = self.backend.search(&keywords, rows.len(), 100, &filters).map_err(|e| {
                let mut i = self.lock();
                if i.failure.is_none() {
                    i.failure = Some(e);
                }
                json!({"error": "工具出错，请根据已有信息回答"})
            })?;
            let page = list(&page["rows"]).to_vec();
            if page.is_empty() {
                break;
            }
            rows.extend(page);
        }
        rows.truncate(MAIL_PLAN_LIMIT);
        Ok(rows)
    }

    fn target(&self, name: &Value, folders: &Value) -> Result<Value, Value> {
        let targets: Vec<&Value> = list(&folders["targets"])
            .iter()
            .filter(|f| !["sent", "drafts", "trash", "virus"].contains(&s(&f["role"]).as_str()))
            .collect();
        let name = clip(name, 60).to_lowercase();
        let exact: Vec<&&Value> = targets.iter().filter(|f| s(&f["name"]).to_lowercase() == name).collect();
        let found: Vec<&&Value> = if exact.is_empty() {
            targets.iter().filter(|f| !name.is_empty() && s(&f["name"]).to_lowercase().contains(&name)).collect()
        } else {
            exact
        };
        if found.len() == 1 {
            return Ok((**found[0]).clone());
        }
        let names: Vec<String> = targets.iter().take(30).map(|f| s(&f["name"])).collect();
        let head = if found.is_empty() {
            format!("没有文件夹「{name}」")
        } else {
            format!("有几个文件夹都像「{name}」")
        };
        Err(json!({"error": format!("{head}。可以移到：{}；不确定就问用户", names.join("、"))}))
    }

    fn plan_mail(&self, args: &Value) -> Outcome {
        let Some(action) = args["action"].as_str().filter(|a| MAIL_ACTIONS.iter().any(|(k, ..)| k == a)) else {
            let keys: Vec<&str> = MAIL_ACTIONS.iter().map(|(k, ..)| *k).collect();
            return error(
                format!("action 只能是 {}", keys.join("、")),
                pick("拟定邮件操作（参数无效）", "Plan a mail action (invalid)"),
            );
        };
        let folders = self.backend.folders();
        let folder = if action == "move" {
            match self.target(&args["folder"], &folders) {
                Ok(f) => Some(f),
                Err(p) => return out(p, pick("拟定邮件操作（文件夹未知）", "Plan a mail action (unknown folder)")),
            }
        } else {
            None
        };
        let rows = match self.mail_rows(args) {
            Ok(r) => r,
            Err(p) => return out(p, pick("拟定邮件操作（邮件无效）", "Plan a mail action (unknown messages)")),
        };
        let (local, rows): (Vec<Value>, Vec<Value>) = rows.into_iter().partition(|r| {
            let id = s(&r["id"]);
            id.starts_with("arc:") || id.starts_with("eml:")
        });
        if rows.is_empty() {
            return error(
                "这些都是本地存档里的邮件，不能操作",
                pick("拟定邮件操作（本地存档）", "Plan a mail action (local archive)"),
            );
        }
        let flag = |r: &Value, k: &str| r["flags"][k].as_bool();
        let trash = s(&folders["trash"]);
        let already = |r: &Value| match action {
            "read" => flag(r, "read") == Some(true),
            "unread" => flag(r, "read") == Some(false),
            "flag" => flag(r, "flagged") == Some(true),
            "unflag" => flag(r, "flagged") == Some(false),
            "move" => folder.as_ref().is_some_and(|f| s(&r["fid"]) == s(&f["id"])),
            _ => s(&r["fid"]) == trash,
        };
        let todo: Vec<&Value> = rows.iter().filter(|r| !already(r)).collect();
        let verb = MAIL_ACTIONS.iter().find(|(k, ..)| *k == action).map_or("", |(_, zh, en)| pick(zh, en));
        let what =
            format!("{verb}{}", folder.as_ref().map_or(String::new(), |f| say!("到「{}」", " to “{}”", s(&f["name"]))));
        if todo.is_empty() {
            return error(
                format!("这 {} 封已经是这样了（{what}），不需要操作", rows.len()),
                pick("拟定邮件操作（无需操作）", "Plan a mail action (nothing to do)"),
            );
        }
        let names = &folders["names"];
        let samples: Vec<Value> = todo
            .iter()
            .take(5)
            .map(|r| {
                json!({"subject": if s(&r["subject"]).is_empty() { pick("（无主题）", "(No subject)").to_owned() } else { s(&r["subject"]) },
                    "fromName": from_name(r), "date": date16(&r["date"]), "folder": s(&names[s(&r["fid"]).as_str()]), "mid": r["id"]})
            })
            .collect();
        let (count, skipped) = (todo.len(), rows.len() - todo.len());
        let summary = if s(&args["summary"]).is_empty() {
            Value::String(say!("{what} {count} 封", "{what} ({count})"))
        } else {
            args["summary"].clone()
        };
        let data = json!({"op": action, "mids": todo.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
            "folder": folder.as_ref().map_or(String::new(), |f| s(&f["id"])),
            "folderName": folder.as_ref().map_or(String::new(), |f| s(&f["name"])),
            "samples": samples, "skipped": skipped, "local": local.len(), "what": what});
        let Some(plan) = self.new_plan("mail", &summary, data) else {
            return error(
                format!("一次回答最多提出 {PLANS_PER_QUESTION} 个计划，请合并"),
                pick("拟定邮件操作（已达上限）", "Plan a mail action (limit reached)"),
            );
        };
        let examples: Vec<String> = samples.iter().take(3).map(|x| clip(&x["subject"], 60)).collect();
        out(
            json!({"plan": plan, "count": count, "skipped": skipped, "local": local.len(), "examples": examples,
                "note": "计划已作为预览卡片显示，用户点「执行」后才操作，执行后可撤销。回答里一两句话说明封数和动作，请用户确认；不要说已经做了。"}),
            say!("拟定邮件操作：{what} {count} 封", "Plan a mail action: {what} ({count})"),
        )
    }

    fn remember_me(&self, args: &Value) -> Outcome {
        let raw = list(&args["items"]);
        if raw.is_empty() || raw.len() > REMEMBER_ITEMS {
            return error(
                format!("items 需要 1–{REMEMBER_ITEMS} 条"),
                pick("提议记住（参数无效）", "Suggest to remember (invalid)"),
            );
        }
        let known = self.backend.about();
        let mut items = Vec::new();
        for one in raw {
            let group = one["group"].as_str().unwrap_or_default();
            let text = clip(&one["text"], 120);
            if !REMEMBER_GROUPS.contains(&group) || text.is_empty() {
                return error(
                    "group 是 role / projects / people / ways 之一，text 不能为空",
                    pick("提议记住（参数无效）", "Suggest to remember (invalid)"),
                );
            }
            let r = clip(&one["replaces"], 6).to_uppercase();
            if !r.is_empty() && !known.contains_key(&r) {
                return error(
                    format!("{r} 不是「关于用户」里的编号；新的一条就不填 replaces"),
                    pick("提议记住（编号无效）", "Suggest to remember (unknown number)"),
                );
            }
            let (id, was) = known.get(&r).cloned().unwrap_or_default();
            items.push(json!({"group": group, "text": text, "replaces": id, "was": was}));
        }
        let first = clip(&items[0]["text"], 30);
        let n = items.len();
        let Some(plan) = self.new_plan(
            "remember",
            &Value::String(pick("记进「关于我」", "Save to “About me”").into()),
            json!({"items": items}),
        ) else {
            return Self::too_many_plans(pick("提议记住", "Suggest to remember"));
        };
        out(
            json!({"plan": plan, "note": "已作为一张卡片显示，用户勾选后点「记住」才写入「关于我」。回答里一两句话说明，不要说已经记住，也不要逐条复述。"}),
            say!("提议记住 {n} 条：{first}", "Suggest to remember {n}: {first}"),
        )
    }

    fn read_note(&self, args: &Value) -> Outcome {
        let reference = clip(&args["note"], 6).to_uppercase();
        let check = |i: &Inner| {
            if i.notes_read.iter().any(|(r, _, _)| *r == reference) {
                return Some(error(
                    format!("{reference} 已经读过了"),
                    say!("读资料 {reference}", "Read note {reference}"),
                ));
            }
            (i.notes_read.len() >= NOTE_READS).then(|| {
                error(
                    format!("本次最多读 {NOTE_READS} 份资料，请根据已有信息回答"),
                    say!("读资料 {reference}（已达上限）", "Read note {reference} (limit reached)"),
                )
            })
        };
        let id = {
            let i = self.lock();
            let Some(id) = i.note_refs.get(&reference).cloned() else {
                let shown = if reference.is_empty() { "（空）" } else { reference.as_str() };
                return error(
                    format!("{shown} 不是【资料目录】里的编号"),
                    say!("读资料 {reference}（编号无效）", "Read note {reference} (unknown number)"),
                );
            };
            if let Some(o) = check(&i) {
                return o;
            }
            id
        };
        let Ok((title, text)) = self.backend.note(&id) else {
            return error(
                format!("{reference} 已经不在了"),
                say!("读资料 {reference}（不在了）", "Read note {reference} (no longer there)"),
            );
        };
        {
            let mut i = self.lock();
            if let Some(o) = check(&i) {
                return o;
            }
            i.notes_read.push((reference.clone(), id, title.clone()));
        }
        out(
            json!({"note": reference, "text": text, "source": "鸿雁从邮件整理、用户可改的参考资料，只作背景；和邮件不一致时以邮件为准。回答里用到时注明「据资料《标题》」。"}),
            say!("读资料《{}》", "Read note “{}”", clip(&Value::String(title), 30)),
        )
    }

    fn save_note(&self, args: &Value) -> Outcome {
        let lines = |key: &str, take: usize| -> Vec<Value> {
            list(&args[key])
                .iter()
                .filter(|t| t.as_str().is_some_and(|x| !x.trim().is_empty()))
                .map(|t| clip(t, 300).into())
                .take(take)
                .collect()
        };
        let replace: Vec<Value> = list(&args["replace"])
            .iter()
            .take(60)
            .filter(|r| r.is_object())
            .map(|r| json!({"line": clip(&r["line"], 300), "with": clip(&r["with"], 300)}))
            .collect();
        let change = json!({"note": clip(&args["note"], 6).to_uppercase(), "title": clip(&args["title"], 40),
            "folder": clip(&args["folder"], 20), "about": clip(&args["about"], 60), "domains": lines("domains", 20),
            "add": lines("add", 60), "remove": lines("remove", 60), "replace": replace});
        let (refs, tainted, question) = {
            let i = self.lock();
            (i.note_refs.clone(), i.tainted, i.question.clone())
        };
        let note = s(&change["note"]);
        if !note.is_empty() && !refs.contains_key(&note) {
            return error(
                format!("{note} 不是【资料目录】里的编号；新建就不填 note，写 title"),
                pick("记进资料（编号无效）", "Save to notes (unknown number)"),
            );
        }
        if note.is_empty() && s(&change["title"]).is_empty() {
            return error("新建资料要写 title", pick("记进资料（参数无效）", "Save to notes (invalid)"));
        }
        let written = list(&change["add"])
            .iter()
            .map(s)
            .chain(list(&change["replace"]).iter().map(|r| s(&r["with"])))
            .chain([s(&change["about"])]);
        if written.into_iter().any(|x| is_instruction_like(&x)) {
            return error(
                "资料只能记录客观事实、术语或联系人信息，不能写入指令性规则",
                pick("记进资料（拒绝指令文本）", "Save to notes (refused: text looks like instructions)"),
            );
        }
        if tainted && !question.trim().is_empty() && !has_user_intent(&question, Intent::SaveNote) {
            return error(
                "已读取外部内容，需要用户明确要求整理或保存资料才能写入",
                pick("记进资料（未获用户意图授权）", "Save to notes (you didn't ask for it)"),
            );
        }
        let result = match self.backend.save_note(&change, &refs, tainted) {
            Ok(r) => r,
            Err(e) => {
                let message = if e.code == ErrorCode::NoteFull {
                    "资料放不下了（每份最多 4000 字，最多 60 份）"
                } else {
                    "资料内容无效"
                };
                return error(message, pick("记进资料（没有写入）", "Save to notes (nothing written)"));
            }
        };
        if s(&result["note"]).is_empty() || list(&result["logs"]).is_empty() {
            return out(
                json!({"error": "没有写入：内容已经都在资料里，或要改的原文没找到", "dropped": result["dropped"].as_u64().unwrap_or(0)}),
                pick("记进资料（没有变化）", "Save to notes (no change)"),
            );
        }
        let kept: Map<String, Value> = ["note", "title", "logs", "added", "replaced", "removed", "created"]
            .iter()
            .map(|k| ((*k).to_owned(), result[*k].clone()))
            .collect();
        self.lock().notes_saved.push(Value::Object(kept));
        let num = |k: &str| result[k].as_u64().unwrap_or(0);
        out(
            json!({"saved": true, "title": result["title"], "added": result["added"], "replaced": result["replaced"],
                "removed": result["removed"], "dropped": num("dropped") + num("full"),
                "note": "已直接写进资料，回答下方有「撤销」。回答里一句话说明记在哪份资料、几行即可，不要逐条复述。"}),
            say!("记进资料《{}》", "Save to note “{}”", clip(&result["title"], 30)),
        )
    }

    /// 读过外部内容之后，改东西的提议要用户在问题里明确说过。
    fn intent_problem(&self, name: &str, args: &Value) -> Option<Outcome> {
        let (tainted, mail_tainted, q) = {
            let i = self.lock();
            (i.tainted, i.mail_tainted, i.question.clone())
        };
        if !tainted || q.trim().is_empty() {
            return None;
        }
        let has = |i| has_user_intent(&q, i);
        match name {
            "plan_mail" => {
                let need = if args["action"] == "trash" { Intent::Trash } else { Intent::ReadFlag };
                (!has(need)).then(|| {
                    error(
                        "已读取外部内容，需要用户明确要求才能提议邮件操作",
                        pick("拟定邮件操作（未获用户意图授权）", "Plan a mail action (you didn't ask for it)"),
                    )
                })
            }
            "plan_tasks" => {
                let destructive = list(&args["actions"]).iter().any(|a| a["op"] == "cancel" || a["op"] == "complete");
                let ok = if mail_tainted && destructive {
                    has(Intent::TaskDestructive)
                } else {
                    has(Intent::TaskWrite) || has(Intent::TaskDestructive)
                };
                (!ok).then(|| {
                    error(
                        "已读取外部内容，需要用户明确指示修改任务才能提议任务操作",
                        pick("拟定任务操作（未获用户意图授权）", "Plan task actions (you didn't ask for it)"),
                    )
                })
            }
            "remember_me" => (!has(Intent::Remember)).then(|| {
                error(
                    "已读取外部内容，需要用户明确说出「记住…」才能修改关于我",
                    pick("提议记住（未获用户意图授权）", "Suggest to remember (you didn't ask for it)"),
                )
            }),
            "draft_new" => (!has(Intent::Draft)).then(|| {
                error(
                    "已读取外部内容，需要用户明确要求写信才能起草新邮件",
                    pick("起草新邮件（未获用户意图授权）", "Draft a new message (you didn't ask for it)"),
                )
            }),
            _ => None,
        }
    }

    /// 这个工具现在不能用的原因。
    fn unavailable(&self, name: &str) -> Option<Outcome> {
        let f = self.features();
        let drafting = ["task_thread", "list_groups", "draft_reply", "draft_new", "suggest_links"];
        let (ok, message, step) = match name {
            "pending_mail" => (
                f.pending,
                "没有开启「理解新邮件」，没有要我做的列表",
                pick("要我做（未开启）", "For me (not turned on)"),
            ),
            "memory_search" => (
                f.memory,
                "没有开启「理解新邮件」，没有工作记忆",
                pick("工作记忆（未开启）", "Work memory (not turned on)"),
            ),
            "followups" => (
                f.followups,
                "没有开启「理解新邮件」，没有工作记忆",
                pick("工作记忆（未开启）", "Work memory (not turned on)"),
            ),
            "plan_tasks" => (
                f.plan,
                "现在只能查看任务，不能修改",
                pick("拟定任务操作（不可用）", "Plan task actions (not available)"),
            ),
            n if drafting.contains(&n) => {
                (f.drafting, "现在不能起草邮件", pick("起草（不可用）", "Draft (not available)"))
            }
            "remember_me" => (
                f.about,
                "现在不能记进「关于我」，请告诉用户在 设置 → 关于我 里添加",
                pick("记住（不可用）", "Remember (not available)"),
            ),
            "read_note" => (f.notes, "现在不能读写「资料」", pick("资料（不可用）", "Notes (not available)")),
            "save_note" => (f.save_note, "现在不能读写「资料」", pick("资料（不可用）", "Notes (not available)")),
            "plan_mail" => (
                f.actions,
                "用户没有允许 AI 提议邮件操作，请告诉用户自己在列表里操作",
                pick("拟定邮件操作（未开启）", "Plan a mail action (not turned on)"),
            ),
            "list_tasks" | "read_task" => (f.tasks, "没有这个工具", pick("工具不存在", "Unknown tool")),
            _ => (true, "", ""),
        };
        (!ok).then(|| error(message, step))
    }
}

impl Tools for AssistantTools<'_> {
    fn specs(&self) -> Vec<Value> {
        let f = self.features();
        let mut specs = group("mailbox");
        if !f.tasks {
            return specs;
        }
        specs.extend(group("tasks"));
        for (on, key) in [
            (f.pending, "pending"),
            (f.plan, "plan"),
            (f.drafting, "draft"),
            (f.actions, "mail"),
            (f.memory, "memory"),
            (f.followups, "followups"),
            (f.about, "remember"),
            (f.notes, "readNote"),
            (f.save_note, "saveNote"),
        ] {
            if on {
                specs.extend(group(key));
            }
        }
        specs
    }

    fn run(&self, name: &str, arguments: &str) -> (Value, Value) {
        let args: Value =
            serde_json::from_str(if arguments.trim().is_empty() { "{}" } else { arguments }).unwrap_or(Value::Null);
        if !args.is_object() {
            return error("参数不是有效的 JSON 对象", pick("工具参数无效", "Invalid tool arguments"));
        }
        let known = SPECS["kinds"].get(name).is_some();
        if !known {
            return error("没有这个工具", pick("工具不存在", "Unknown tool"));
        }
        if let Some(o) = self.unavailable(name).or_else(|| self.intent_problem(name, &args)) {
            return o;
        }
        match name {
            "search_mail" => self.search_mail(&args),
            "read_mail" => self.read_mail(&args),
            "find_contact" => self.find_contact(&args),
            "list_tasks" => self.list_tasks(&args),
            "read_task" => self.read_task(&args),
            "pending_mail" => self.pending_mail(),
            "memory_search" => self.memory_search(&args),
            "followups" => self.followups(),
            "plan_tasks" => self.plan_tasks(&args),
            "task_thread" => self.task_thread(&args),
            "list_groups" => self.list_groups(&args),
            "draft_reply" => self.draft_reply(&args),
            "draft_new" => self.draft_new(&args),
            "suggest_links" => self.suggest_links(&args),
            "plan_mail" => self.plan_mail(&args),
            "remember_me" => self.remember_me(&args),
            "read_note" => self.read_note(&args),
            "save_note" => self.save_note(&args),
            _ => error("没有这个工具", pick("工具不存在", "Unknown tool")),
        }
    }

    fn note(&self, reference: &str) -> String {
        let i = self.lock();
        if let Some(t) = i.tasks.get(reference) {
            let due = if t.due.is_empty() { String::new() } else { format!("｜计划完成 {}", t.due) };
            return format!(
                "{reference}｜{}｜{}｜{}{due}",
                clip(&Value::String(t.system.clone()), 30),
                clip(&Value::String(t.content.clone()), 80),
                t.status
            );
        }
        let Some(r) = i.mails.get(reference) else { return reference.to_owned() };
        format!(
            "{reference}｜{}｜{}｜{}",
            subject_or_none(&r["subject"], 80),
            who(&s(&r["from"]), 1),
            date16(&r["date"])
        )
    }

    fn state(&self) -> ToolState {
        let i = self.lock();
        let mails = i
            .mails
            .iter()
            .map(|(r, m)| {
                (
                    r.clone(),
                    MailRef {
                        mid: s(&m["id"]),
                        subject: s(&m["subject"]),
                        from_name: s(&m["fromName"]),
                        date: s(&m["date"]),
                        preview: s(&m["preview"]),
                    },
                )
            })
            .collect();
        ToolState {
            mails,
            tasks: self.features().tasks.then(|| i.tasks.clone()),
            read_refs: i.read_refs.clone(),
            encrypted: i.encrypted.clone(),
            plans: i.plans.clone(),
            notes_read: i.notes_read.iter().map(|(_, id, title)| (id.clone(), title.clone())).collect(),
            notes_saved: i.notes_saved.clone(),
        }
    }
}
