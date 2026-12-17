//! 沙特 NG 任务文件夹的任务管理规则（AGENTS.md、任务管理说明.md）：检查和默认值。纯函数，不存盘、不读文件。

use chrono::NaiveDate;
use hy_core::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// （字段，表头）：任务表的 15 列，顺序即工作簿的列序。
pub const COLUMNS: [(&str, &str); 15] = [
    ("id", "编号"),
    ("system", "系统"),
    ("content", "任务内容"),
    ("priority", "优先级"),
    ("status", "状态"),
    ("latest", "最新进展"),
    ("owner", "负责人／责任边界"),
    ("start", "开始日期"),
    ("due", "计划完成日期"),
    ("end", "结束日期"),
    ("blockers", "阻塞与依赖"),
    ("next", "下一步"),
    ("updated", "最近更新日期"),
    ("history", "进展与历史记录"),
    ("acceptance", "完成／验收标准"),
];
pub const DATE_FIELDS: [&str; 4] = ["start", "due", "end", "updated"];
pub const OPEN_STATUSES: [&str; 5] = ["未开始", "待处理", "进行中", "受阻", "待验收"];
pub const DONE: &str = "已完成";
pub const CANCELED: &str = "已取消";
pub const PRIORITIES: [&str; 4] = ["高", "中", "低", ""];
pub const OPEN_SHEET: &str = "未完成任务";
pub const DONE_SHEET: &str = "已完成任务";
pub const CANCELED_SHEET: &str = "已取消任务";
/// 2026-10-15 确认：用户本人是默认负责人。
pub const OWNER_DEFAULT: &str = "用户本人";
pub const TEXT_LIMIT: usize = 20000;

/// 一条任务。字段名与原数据相同；不认识的字段原样保留。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub id: i64,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub system: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub content: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub priority: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub status: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub latest: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub owner: String,
    pub start: When,
    pub due: When,
    pub end: When,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub blockers: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub next: String,
    pub updated: When,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub history: String,
    #[serde(deserialize_with = "hy_core::stored::null_default")]
    pub acceptance: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 日期字段的值：ISO 日期（或空），或从 Excel 读来、认不出日期的原文（原系统存成 `{"text": …}`，导出时原样写回）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct When {
    pub value: String,
    /// 原文（不是日期）。
    pub text: bool,
}

impl When {
    pub fn day(value: impl Into<String>) -> Self {
        Self { value: value.into(), text: false }
    }

    pub fn text(value: impl Into<String>) -> Self {
        Self { value: value.into(), text: true }
    }

    /// 显示的文字（原文或日期）。
    pub fn shown(&self) -> &str {
        &self.value
    }

    /// 是真正的日期时给出它（原文即使长得像日期也不算，与原系统一致）。
    pub fn as_day(&self) -> Option<&str> {
        (!self.text && is_day(&self.value)).then_some(self.value.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }
}

impl From<&str> for When {
    fn from(value: &str) -> Self {
        Self::day(value)
    }
}

impl Serialize for When {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.text {
            let mut map = serde_json::Map::new();
            map.insert("text".into(), Value::String(self.value.clone()));
            map.serialize(s)
        } else {
            s.serialize_str(&self.value)
        }
    }
}

impl<'de> Deserialize<'de> for When {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Option::<Value>::deserialize(d)? {
            None | Some(Value::Null) => Self::default(),
            Some(Value::String(v)) => Self::day(v),
            Some(Value::Object(m)) => Self::text(m.get("text").and_then(Value::as_str).unwrap_or_default()),
            Some(_) => return Err(serde::de::Error::custom("date field")),
        })
    }
}

impl Task {
    pub fn blank(id: i64) -> Self {
        Self { id, ..Self::default() }
    }

    /// 文字字段的值（id 以外）；不认识的字段为 None。
    pub fn get(&self, field: &str) -> Option<&str> {
        Some(match field {
            "system" => &self.system,
            "content" => &self.content,
            "priority" => &self.priority,
            "status" => &self.status,
            "latest" => &self.latest,
            "owner" => &self.owner,
            "start" => self.start.shown(),
            "due" => self.due.shown(),
            "end" => self.end.shown(),
            "blockers" => &self.blockers,
            "next" => &self.next,
            "updated" => self.updated.shown(),
            "history" => &self.history,
            "acceptance" => &self.acceptance,
            _ => return None,
        })
    }

    /// 写一个文字字段（id 以外；日期字段写成日期）；不认识的字段返回 false。
    pub fn set(&mut self, field: &str, value: String) -> bool {
        let date = match field {
            "start" => Some(&mut self.start),
            "due" => Some(&mut self.due),
            "end" => Some(&mut self.end),
            "updated" => Some(&mut self.updated),
            _ => None,
        };
        if let Some(slot) = date {
            *slot = When::day(value);
            return true;
        }
        let slot = match field {
            "system" => &mut self.system,
            "content" => &mut self.content,
            "priority" => &mut self.priority,
            "status" => &mut self.status,
            "latest" => &mut self.latest,
            "owner" => &mut self.owner,
            "blockers" => &mut self.blockers,
            "next" => &mut self.next,
            "history" => &mut self.history,
            "acceptance" => &mut self.acceptance,
            _ => return false,
        };
        *slot = value;
        true
    }

    pub fn is_open(&self) -> bool {
        OPEN_STATUSES.contains(&self.status.as_str())
    }
}

pub fn label(field: &str) -> &'static str {
    COLUMNS.iter().find(|(f, _)| *f == field).map_or("", |(_, l)| l)
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::TaskInvalid)
}

pub fn is_status(value: &str) -> bool {
    OPEN_STATUSES.contains(&value) || value == DONE || value == CANCELED
}

/// 电脑所在地的「今天」（GLOSSARY 邮件时间）。
pub fn local_today() -> String {
    chrono::Local::now().date_naive().format("%Y-%m-%d").to_string()
}

pub fn sheet_of(status: &str) -> &'static str {
    match status {
        DONE => DONE_SHEET,
        CANCELED => CANCELED_SHEET,
        _ => OPEN_SHEET,
    }
}

/// `YYYY-MM-DD` 且是真实日期。
pub fn is_day(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
        && NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

/// 用户填的日期：`YYYY-MM-DD`，不必填时可为空。
pub fn day(value: &str, required: bool) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() && !required {
        return Ok(String::new());
    }
    if !is_day(value) {
        return Err(invalid());
    }
    Ok(value.into())
}

/// 工作簿存不下的控制字符（\t \n \r 以外）。
fn is_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}')
}

fn has_control(value: &str) -> bool {
    value.chars().any(is_control)
}

/// 去掉工作簿存不下的控制字符。
pub fn strip_control(value: &str) -> String {
    value.chars().filter(|c| !is_control(*c)).collect()
}

pub fn text(value: &str, required: bool) -> AppResult<String> {
    if value.chars().count() > TEXT_LIMIT || (required && value.trim().is_empty()) || has_control(value) {
        return Err(invalid());
    }
    Ok(value.replace("\r\n", "\n"))
}

/// 用户的编辑：只许 allowed 里的字段、值合法；日期须为真实日期。值必须是字符串（null 当空）。
pub fn check_fields(fields: &Map<String, Value>, allowed: &[&str]) -> AppResult<Vec<(String, String)>> {
    let mut clean = Vec::new();
    for (name, value) in fields {
        if !allowed.contains(&name.as_str()) {
            return Err(invalid());
        }
        // null 只对文字和日期算空（与原系统相同：优先级、状态为 null 时无效）。
        let value = match value {
            Value::String(s) => s.as_str(),
            Value::Null if !["priority", "status"].contains(&name.as_str()) => "",
            _ if name == "status" => return Err(AppError::new(ErrorCode::TaskStatusInvalid)),
            _ => return Err(invalid()),
        };
        let checked = match name.as_str() {
            n if DATE_FIELDS.contains(&n) => day(value, false)?,
            "priority" if PRIORITIES.contains(&value) => value.to_owned(),
            "priority" => return Err(invalid()),
            // 完成和取消只能走各自的操作。
            "status" if OPEN_STATUSES.contains(&value) => value.to_owned(),
            "status" => return Err(AppError::new(ErrorCode::TaskStatusInvalid)),
            n => text(value, n == "content")?,
        };
        clean.push((name.clone(), checked));
    }
    Ok(clean)
}

/// 受阻要写明阻塞（只在任务变为受阻时检查）。
pub fn check_blocked(task: &Task) -> AppResult<()> {
    if task.status == "受阻" && task.blockers.trim().is_empty() {
        return Err(AppError::new(ErrorCode::TaskBlockerRequired));
    }
    Ok(())
}

/// 在原有文字后加一行「YYYY-MM-DD：…」，原文字不动。
pub fn append_history(history: &str, on_day: &str, line: &str) -> String {
    let entry = format!("{on_day}：{}", line.trim());
    if history.is_empty() { entry } else { format!("{history}\n{entry}") }
}

pub fn overdue(task: &Task, today: &str) -> bool {
    task.is_open() && task.due.as_day().is_some_and(|due| due < today)
}

/// 留待确认的字段（显示为「待确认」，从不自动填）。
pub fn missing(task: &Task) -> Vec<&'static str> {
    [("owner", &task.owner), ("acceptance", &task.acceptance)]
        .iter()
        .filter(|(_, v)| v.trim().is_empty())
        .map(|(f, _)| *f)
        .collect()
}
