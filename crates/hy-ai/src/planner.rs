//! 任务助手的 AI 部分（原系统 `tasks/assistant.py`）：把一句话或选中的邮件变成任务操作计划的提示词、
//! 给模型的任务数据（不给整个归档）、模型回答的解析。操作本身的规范化和检查在 hy-tasks（`actions`）。
//!
//! 同层不互相依赖：任务以 JSON（hy-tasks 的任务形状）传入，由应用层分好未完成和已归档。

use hy_core::stored::python_json;
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value, json};

pub const MARKER: &str = "鸿雁任务助手"; // 演示模式据此认出这个提示。
const SYSTEM: &str = include_str!("prompts/task_plan.txt");
const MAIL_RULES: &str = include_str!("prompts/task_mail.txt");
const CHECK_TARGET: &str = include_str!("prompts/task_check.txt");
const PLAN_FORMAT: &str = include_str!("prompts/task_format.txt");
const TARGET_AUTO: &str = include_str!("prompts/task_auto.txt");
const TARGET_NEW: &str = include_str!("prompts/task_new.txt");
const ACTION_KEYS: [&str; 3] = ["actions", "ops", "operations"]; // 后两个：有的模型不按格式用的名字。
const PLAN_KEYS: [&str; 7] = ["reply", "questions", "show", "fit", "actions", "ops", "operations"];
pub const PLAN_TOKENS: u32 = 1500;
const RECENT: usize = 30;
const HISTORY_LINES: usize = 6;
pub const FITS: [&str; 3] = ["yes", "no", "unsure"];
const VIEWS: [&str; 4] = ["open", "done", "canceled", "all"];

/// 给模型的任务：未完成的，和按归档顺序排好的已归档的。
#[derive(Clone, Debug, Default)]
pub struct Tasks {
    pub open: Vec<Value>,
    pub archived: Vec<Value>,
}

/// 对话里之前的轮次（页面保存的，问过的问题已回答）。
pub type History = Vec<(String, String)>;

/// 模型的计划。`listed` 是原样的操作列表，交给 `hy_tasks::actions::actions` 规范化。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub reply: String,
    pub questions: Vec<String>,
    pub listed: Value,
    pub candidates: Vec<i64>,
    pub show: Option<Value>,
    pub fit: String,
}

/// 「转为任务」的目标：自动判断、新建，或更新某条任务。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Auto,
    New,
    Task(i64),
}

fn clip(value: Option<&Value>, limit: usize) -> String {
    let text = match value {
        Some(Value::Object(m)) => m.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => String::new(),
        Some(other) => other.to_string(),
    };
    if text.chars().count() <= limit { text } else { format!("{}…", text.chars().take(limit).collect::<String>()) }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
    }
}

/// Python 的 int(x)：整数、截断的小数、去空白后的整数文字。
fn int_of(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.0e18).map(|f| f.trunc() as i64))
        }
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn digit_run(chars: &[char], at: usize) -> usize {
    chars[at..].iter().take(4).take_while(|c| c.is_ascii_digit()).count()
}

/// 这句话提到的任务编号（只算确实是任务的编号）：#12、12号、任务12，或单独的一到四位数字。
pub fn mentioned(text: &str, known: &[i64]) -> Vec<i64> {
    let chars: Vec<char> = text.chars().collect();
    let skip_space = |mut i: usize| {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        i
    };
    let number = |from: usize, n: usize| chars[from..from + n].iter().collect::<String>().parse::<i64>().ok();
    let edge = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_digit() || matches!(c, '.' | ':' | '/'));
    let (mut found, mut i) = (Vec::new(), 0);
    while i < chars.len() {
        let mut hit = None;
        if chars[i] == '#' {
            let at = skip_space(i + 1);
            let n = digit_run(&chars, at);
            if n > 0 {
                hit = Some((number(at, n), at + n));
            }
        }
        if hit.is_none() {
            // 12号：数字（最多 4 位，可回退）后跟空白和「号」。
            let run = digit_run(&chars, i);
            hit = (1..=run).rev().find_map(|n| {
                let after = skip_space(i + n);
                (chars.get(after) == Some(&'号')).then(|| (number(i, n), after + 1))
            });
        }
        if hit.is_none() && chars[i] == '任' && chars.get(i + 1) == Some(&'务') {
            let at = skip_space(i + 2);
            let n = digit_run(&chars, at);
            if n > 0 {
                hit = Some((number(at, n), at + n));
            }
        }
        if hit.is_none() && !edge(i.checked_sub(1).and_then(|p| chars.get(p))) {
            let run = digit_run(&chars, i);
            hit = (1..=run).rev().find(|n| !edge(chars.get(i + n))).map(|n| (number(i, n), i + n));
        }
        match hit {
            Some((value, end)) => {
                if let Some(v) = value.filter(|v| known.contains(v) && !found.contains(v)) {
                    found.push(v);
                }
                i = end;
            }
            None => i += 1,
        }
    }
    found.truncate(10);
    found
}

/// 模型匹配这句话需要的任务数据（不给整个归档）；这句话提到的任务（和 focus：邮件要更新的任务）还带最近几行历史，用来认出重复的进展。
pub fn context(tasks: &Tasks, text: &str, focus: &[i64]) -> Value {
    let id = |t: &Value| t.get("id").and_then(Value::as_i64).unwrap_or(0);
    let all: Vec<&Value> = tasks.open.iter().chain(&tasks.archived).collect();
    let known: Vec<i64> = all.iter().map(|t| id(t)).collect();
    let mut numbers: Vec<i64> = Vec::new();
    for n in focus.iter().copied().filter(|n| known.contains(n)).chain(mentioned(text, &known)) {
        if !numbers.contains(&n) {
            numbers.push(n);
        }
    }
    let row = |t: &Value, full: bool| {
        let mut item = json!({"id": id(t), "system": t.get("system").cloned().unwrap_or(Value::Null), "status": t.get("status").cloned().unwrap_or(Value::Null),
            "content": clip(t.get("content"), if full { 300 } else { 80 })});
        if full {
            for field in ["priority", "latest", "owner", "start", "due", "end", "blockers", "next", "acceptance"] {
                if truthy(t.get(field)) {
                    item[field] = json!(clip(t.get(field), 200));
                }
            }
            if numbers.contains(&id(t)) {
                let history = clip(t.get("history"), 100_000);
                let lines: Vec<&str> = history.trim().split('\n').collect();
                let recent: Vec<String> = lines[lines.len().saturating_sub(HISTORY_LINES)..]
                    .iter()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| clip(Some(&json!(l)), 200))
                    .collect();
                item["recent"] = json!(recent);
            }
        } else if truthy(t.get("end")) {
            item["end"] = json!(clip(t.get("end"), 20));
        }
        item
    };
    let mut open: Vec<&Value> = tasks.open.iter().collect();
    open.sort_by_key(|t| id(t));
    let archived = &tasks.archived[tasks.archived.len().saturating_sub(RECENT)..];
    let named: Vec<&Value> = numbers.iter().filter_map(|n| tasks.archived.iter().find(|t| id(t) == *n)).collect();
    json!({
        "未完成任务": open.iter().map(|t| row(t, true)).collect::<Vec<_>>(),
        "提到的已归档任务": named.iter().map(|t| row(t, true)).collect::<Vec<_>>(),
        "最近归档的任务": archived.iter().filter(|t| !named.iter().any(|n| id(n) == id(t))).map(|t| row(t, false)).collect::<Vec<_>>(),
        "最大编号": known.iter().max().copied().unwrap_or(0),
    })
}

fn message(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
}

fn prompt(today: &str) -> String {
    let yesterday = chrono::NaiveDate::parse_from_str(today, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.pred_opt())
        .map(|d| d.to_string())
        .unwrap_or_default();
    SYSTEM.replace("{today}", today).replace("{yesterday}", &yesterday)
}

fn data(tasks: &Tasks, words: &str, focus: &[i64]) -> String {
    format!("任务数据（JSON）：\n{}", python_json(&context(tasks, words, focus), false))
}

fn user_words<'a>(first: impl IntoIterator<Item = &'a str>, history: &'a History) -> String {
    first
        .into_iter()
        .chain(history.iter().filter(|(r, _)| r == "user").map(|(_, c)| c.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 一句话的任务助手请求。
pub fn build_messages(text: &str, history: &History, tasks: &Tasks, today: &str) -> Vec<Value> {
    let mut messages =
        vec![message("system", &prompt(today)), message("system", &data(tasks, &user_words([text], history), &[]))];
    messages.extend(history.iter().map(|(r, c)| message(r, c)));
    messages.push(message("user", text));
    messages
}

pub fn check_history(history: &Value) -> AppResult<History> {
    let bad = || AppError::new(ErrorCode::InvalidQuestion);
    let turns = history.as_array().filter(|h| h.len() <= 8).ok_or_else(bad)?;
    turns
        .iter()
        .map(|t| {
            let role =
                t.get("role").and_then(Value::as_str).filter(|r| matches!(*r, "user" | "assistant")).ok_or_else(bad)?;
            let content =
                t.get("content").and_then(Value::as_str).filter(|c| c.chars().count() <= 6000).ok_or_else(bad)?;
            Ok((role.to_owned(), content.to_owned()))
        })
        .collect()
}

fn text(value: Option<&Value>, limit: usize) -> String {
    value.and_then(Value::as_str).map(|s| s.trim().chars().take(limit).collect()).unwrap_or_default()
}

fn has_plan_key(value: &Map<String, Value>) -> bool {
    PLAN_KEYS.iter().any(|k| value.contains_key(*k))
}

/// 模型的 JSON → 计划。操作原样交给 hy-tasks 规范化；其余只留认识的。
pub fn parse_plan(content: &str) -> AppResult<Plan> {
    let mut value = crate::json::object(content)?;
    if !has_plan_key(&value) {
        // {"plan": {...}}：有的模型多包一层。
        let inner: Vec<&Map<String, Value>> =
            value.values().filter_map(Value::as_object).filter(|v| has_plan_key(v)).collect();
        if let [only] = inner.as_slice() {
            value = (*only).clone();
        }
    }
    let listed =
        ACTION_KEYS.iter().find_map(|k| value.get(*k).filter(|v| truthy(Some(v))).cloned()).unwrap_or(Value::Null);
    let questions = value
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|q| q.as_str().is_some_and(|s| !s.trim().is_empty()))
        .map(|q| text(Some(q), 300))
        .take(5)
        .collect();
    let mut candidates = Vec::new();
    for c in value.get("candidates").and_then(Value::as_array).into_iter().flatten().filter_map(int_of) {
        if !candidates.contains(&c) {
            candidates.push(c);
        }
    }
    candidates.truncate(3);
    let show = value.get("show").and_then(Value::as_object).map(|show| {
        let mut ids: Vec<i64> = Vec::new();
        for i in show.get("ids").and_then(Value::as_array).into_iter().flatten().filter_map(int_of) {
            if !ids.contains(&i) {
                ids.push(i);
            }
        }
        ids.truncate(100);
        let view = show.get("view").and_then(Value::as_str).filter(|v| VIEWS.contains(v)).unwrap_or("all");
        json!({"view": view, "query": text(show.get("query"), 100), "ids": ids})
    });
    let fit = value.get("fit").and_then(Value::as_str).filter(|f| FITS.contains(f)).unwrap_or_default().to_owned();
    Ok(Plan { reply: text(value.get("reply"), 500), questions, listed, candidates, show, fit })
}

/// 计划为什么是空的，写本机日志用：键、类型和数量，从不含文字。
pub fn plan_shape(content: &str) -> String {
    let tail = if content.trim_end().ends_with('}') { "ends with }" } else { "cut off?" };
    let chars = content.chars().count();
    let (Some(start), Some(end)) = (content.find('{'), content.rfind('}')) else {
        return format!("not JSON, {chars} chars, {tail}");
    };
    let value: Value = match content.get(start..=end).map(serde_json::from_str) {
        Some(Ok(v)) => v,
        _ => return format!("not JSON, {chars} chars, {tail}"),
    };
    let Value::Object(value) = value else { return format!("not an object, {chars} chars") };
    let safe = |s: Option<&str>| -> String {
        let ok = s.is_some_and(|s| {
            let mut c = s.chars();
            c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
                && s.chars().count() <= 20
                && c.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        });
        if ok { s.unwrap_or_default().to_owned() } else { "?".to_owned() }
    };
    let mut keys: Vec<String> = value.keys().map(|k| safe(Some(k))).collect();
    keys.sort();
    keys.truncate(12);
    let listed = ACTION_KEYS.iter().find_map(|k| value.get(*k));
    let ops = match listed {
        Some(Value::Array(items)) => items
            .iter()
            .take(5)
            .filter_map(Value::as_object)
            .map(|i| safe(i.get("op").and_then(Value::as_str)))
            .collect::<Vec<_>>()
            .join(","),
        _ => String::new(),
    };
    let (kind, count) = match listed {
        Some(Value::Array(a)) => ("list", a.len().to_string()),
        Some(Value::Object(m)) => ("dict", m.len().to_string()),
        Some(Value::String(_)) => ("str", "-".to_owned()),
        Some(Value::Null) | None => ("NoneType", "-".to_owned()),
        Some(Value::Bool(_)) => ("bool", "-".to_owned()),
        Some(Value::Number(n)) => (if n.is_f64() { "float" } else { "int" }, "-".to_owned()),
    };
    format!("keys [{}], actions {kind} {count} [{ops}], {chars} chars, {tail}", keys.join(","))
}

/// 邮件作为资料放在随机标记之间（邮件文字冒充不了结束标记）。邮件的键：subject、fromText、day、time、toText、attachments、text。
pub fn mail_material(mails: &[Map<String, Value>]) -> (String, String, String) {
    let token = hy_core::id::random_hex(6);
    let (open, close) = (format!("<<<MAIL-{token}>>>"), format!("<<<END-{token}>>>"));
    let get = |m: &Map<String, Value>, k: &str| clip(m.get(k), usize::MAX);
    let parts: Vec<String> = mails
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mut lines = vec![
                format!("邮件 {}", i + 1),
                format!("主题：{}", get(m, "subject")),
                format!("发件人：{}", get(m, "fromText")),
                format!("日期：{}（沙特时间 {}）", get(m, "day"), get(m, "time")),
            ];
            if truthy(m.get("toText")) {
                lines.push(format!("收件人：{}", get(m, "toText")));
            }
            let files: Vec<String> = m
                .get("attachments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|a| clip(Some(a), usize::MAX))
                .collect();
            if !files.is_empty() {
                lines.push(format!("附件（只有文件名，未读取内容）：{}", files.join("、")));
            }
            let body = get(m, "text");
            lines.push(format!("正文：\n{}", if body.is_empty() { "（没有正文）" } else { &body }));
            lines.join("\n")
        })
        .collect();
    let material = parts.join("\n\n").replace(&open, "").replace(&close, "");
    let block = format!("{open}\n{material}\n{close}");
    (open, close, block)
}

/// 「转为任务」的请求：任务规则、目标（自动 / 新建 / 某条任务）、邮件。
/// check：自动更新某条任务时，先问邮件是否属于它。
pub fn build_mail_messages(
    mails: &[Map<String, Value>],
    target: Target,
    extra: &str,
    history: &History,
    tasks: &Tasks,
    today: &str,
    check: bool,
) -> Vec<Value> {
    let subjects: Vec<String> = mails.iter().map(|m| clip(m.get("subject"), usize::MAX)).collect();
    let words = user_words(std::iter::once(extra).chain(subjects.iter().map(String::as_str)), history);
    let focus: Vec<i64> = match target {
        Target::Task(id) => vec![id],
        _ => Vec::new(),
    };
    let (open, close, material) = mail_material(mails);
    let goal = match target {
        Target::Auto => TARGET_AUTO.to_owned(),
        Target::New => TARGET_NEW.to_owned(),
        Target::Task(id) if check => CHECK_TARGET.replace("{id}", &id.to_string()),
        Target::Task(id) => format!("用户要求：用这些邮件更新任务 #{id}（只对这一条操作，不新建）。"),
    };
    let rules = MAIL_RULES.replace("{open}", &open).replace("{close}", &close).replace("{target}", &goal);
    let mut messages = vec![
        message("system", &prompt(today)),
        message("system", &rules),
        message("system", &data(tasks, &words, &focus)),
    ];
    messages.push(message("user", &format!("请根据下面的邮件生成任务操作计划（JSON）。\n{material}")));
    messages.extend(history.iter().map(|(r, c)| message(r, c)));
    if !extra.is_empty() {
        messages.push(message("user", &format!("补充说明：{extra}")));
    }
    if let Some(last) = messages.last_mut().filter(|m| m["role"] == "user") {
        // 格式说明在很上面（后面还接了「关于我」），最后再说一次。
        let format = if check && matches!(target, Target::Task(_)) {
            PLAN_FORMAT.replace("\"candidates\":[编号]}", "\"candidates\":[编号],\"fit\":\"yes|no|unsure\"}")
        } else {
            PLAN_FORMAT.to_owned()
        };
        last["content"] = json!(format!("{}\n\n{format}", last["content"].as_str().unwrap_or_default()));
    }
    messages
}
