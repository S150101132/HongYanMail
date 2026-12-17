//! 任务助手的操作（原系统 `tasks/assistant.py` 的非 AI 部分）：一项操作的规范形状、页面送回的计划的检查、
//! 同一计划里新任务的引用（#N1）、历史行后面的来源说明。模型回答的解析在 hy-ai，交给这里规范化。

use crate::rules::OPEN_STATUSES;
use hy_core::{AppError, AppResult, ErrorCode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

pub const OPS: [&str; 6] = ["progress", "update", "complete", "cancel", "reopen", "create"];
pub const MAX_ACTIONS: usize = 10;
pub const MAX_TEXT: usize = 1000;
const FIELD_NAMES: [&str; 13] = [
    "system",
    "content",
    "priority",
    "status",
    "latest",
    "owner",
    "start",
    "due",
    "end",
    "blockers",
    "next",
    "updated",
    "acceptance",
];
const MAIL_KEYS: [&str; 6] = ["mid", "messageId", "subject", "from", "date", "source"];

/// 同一计划里还没有编号的新任务：#N 加一到两位数字（后面不再跟数字，所以整段数字一起取再看长度）。
static REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#\s*(N[0-9]+)").unwrap_or_else(|_| unreachable!()));

fn is_ref(name: &str) -> bool {
    (2..=3).contains(&name.len())
}

fn has_ref(value: &str) -> bool {
    REF.captures_iter(value).any(|c| is_ref(&c[1]))
}
static REF_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^N[0-9]{1,2}$").unwrap_or_else(|_| unreachable!()));

/// 一项操作（与原系统的 JSON 同形：只有这个操作用得到的键）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mails: Option<Vec<Map<String, Value>>>,
}

impl Action {
    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }

    pub fn date(&self) -> &str {
        self.date.as_deref().unwrap_or_default()
    }

    pub fn note(&self) -> &str {
        self.note.as_deref().unwrap_or_default()
    }

    pub fn reason(&self) -> &str {
        self.reason.as_deref().unwrap_or_default()
    }

    pub fn fields(&self) -> Map<String, Value> {
        self.fields.clone().unwrap_or_default()
    }

    pub fn mails(&self) -> &[Map<String, Value>] {
        self.mails.as_deref().unwrap_or_default()
    }
}

fn text(value: Option<&Value>, limit: usize) -> String {
    value.and_then(Value::as_str).map(|s| s.trim().chars().take(limit).collect()).unwrap_or_default()
}

/// Python `int(x)`：整数、截断的小数、两端空白的整数文字。
fn int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.0e15).map(|f| f.trunc() as i64))
        }
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// 模型或页面给的一项 → 规范的操作；认不出的操作、没有编号的修改返回 None（操作执行时还会再检查值）。
pub fn action(item: &Value) -> Option<Action> {
    let op = item
        .get("op")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .filter(|op| OPS.contains(&op.as_str()))?;
    let mut a = Action { op: op.clone(), ..Action::default() };
    if op != "create" {
        a.id = Some(int(item.get("id"))?);
    }
    let fields: Map<String, Value> = item
        .get("fields")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(k, _)| FIELD_NAMES.contains(&k.as_str()))
                .filter_map(|(k, v)| Some((k.clone(), Value::String(v.as_str()?.trim().to_owned()))))
                .collect()
        })
        .unwrap_or_default();
    match op.as_str() {
        "progress" => {
            a.text = Some(text(item.get("text"), MAX_TEXT));
            a.date = Some(text(item.get("date"), 10));
            a.latest = Some(item.get("latest") != Some(&Value::Bool(false)));
            a.fields = Some(
                fields.into_iter().filter(|(k, _)| matches!(k.as_str(), "status" | "next" | "blockers")).collect(),
            );
        }
        "update" | "create" => {
            a.fields = Some(fields);
            a.note = Some(text(item.get("note"), 300));
            if op == "create" {
                a.reference =
                    item.get("ref").and_then(Value::as_str).filter(|r| REF_NAME.is_match(r)).map(str::to_owned);
            }
        }
        "complete" => {
            a.date = Some(text(item.get("date"), 10));
            a.note = Some(text(item.get("note"), 300));
        }
        "cancel" => {
            a.reason = Some(text(item.get("reason"), 300));
            a.date = Some(text(item.get("date"), 10));
        }
        _ => {
            let status =
                item.get("status").and_then(Value::as_str).filter(|s| OPEN_STATUSES.contains(s)).unwrap_or("进行中");
            a.status = Some(status.to_owned());
            a.reason = Some(text(item.get("reason"), 300));
        }
    }
    // 操作来自哪封邮件（由应用设置，不是模型）。
    if let Some(mails) = item.get("mails").and_then(Value::as_array).filter(|m| !m.is_empty()) {
        let kept: Vec<Map<String, Value>> = mails
            .iter()
            .take(5)
            .filter(|m| m.get("mid").is_some_and(|v| !v.is_null() && v != "" && v != &Value::Bool(false)))
            .map(|m| {
                MAIL_KEYS
                    .iter()
                    .map(|k| {
                        let v = match m.get(*k) {
                            None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
                            Some(Value::String(s)) => s.chars().take(500).collect(),
                            Some(other) => other.to_string().chars().take(500).collect(),
                        };
                        ((*k).to_owned(), Value::String(v))
                    })
                    .collect()
            })
            .collect();
        a.mails = Some(kept);
    }
    Some(a)
}

/// 列表（或单个对象）里的操作，最多 MAX_ACTIONS 项。
pub fn actions(listed: &Value) -> Vec<Action> {
    let items: Vec<&Value> = match listed {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![listed],
        _ => Vec::new(),
    };
    items.into_iter().take(MAX_ACTIONS).filter_map(action).collect()
}

/// 页面送回来要执行的计划：与模型计划同样规范化。
pub fn check_actions(list: &Value) -> AppResult<Vec<Action>> {
    match list.as_array() {
        Some(items) if !items.is_empty() && items.len() <= MAX_ACTIONS => Ok(actions(list)),
        _ => Err(AppError::new(ErrorCode::TaskInvalid)),
    }
}

/// 操作文字里的 #N1 → 那个新任务得到的编号；仍指着没建出来的新任务时 None。
pub fn resolve_refs(action: &Action, ids: &BTreeMap<String, i64>) -> Option<Action> {
    let fix = |value: &str| {
        REF.replace_all(value, |c: &regex::Captures<'_>| match ids.get(&c[1]).filter(|_| is_ref(&c[1])) {
            Some(n) => format!("#{n}"),
            None => c[0].to_owned(),
        })
        .into_owned()
    };
    let mut out = action.clone();
    for slot in [&mut out.text, &mut out.note, &mut out.reason] {
        if let Some(v) = slot.as_mut() {
            *v = fix(v);
        }
    }
    if let Some(fields) = out.fields.as_mut() {
        for v in fields.values_mut() {
            if let Some(s) = v.as_str() {
                *v = Value::String(fix(s));
            }
        }
    }
    let texts = [&out.text, &out.note, &out.reason].into_iter().flatten().cloned();
    let fields = out.fields.iter().flat_map(|f| f.values().filter_map(Value::as_str).map(str::to_owned));
    if texts.chain(fields).any(|v| has_ref(&v)) { None } else { Some(out) }
}

/// （邮件：主题，MM-DD）：历史行来自哪封邮件，Excel 的历史记录里也留着。
pub fn source_note(mails: &[Map<String, Value>]) -> String {
    let Some(first) = mails.first() else { return String::new() };
    let field = |k: &str| first.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let subject = Some(field("subject")).filter(|s| !s.is_empty()).unwrap_or_else(|| "（无主题）".into());
    let subject = if subject.chars().count() <= 40 {
        subject
    } else {
        format!("{}…", subject.chars().take(40).collect::<String>())
    };
    let more = if mails.len() > 1 { format!(" 等 {} 封", mails.len()) } else { String::new() };
    let day: String = field("date").chars().skip(5).take(5).collect();
    format!("（邮件：{subject}{more}{}）", if day.is_empty() { String::new() } else { format!("，{day}") })
}
