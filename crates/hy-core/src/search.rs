//! 高级搜索筛选：校验页面送来的条件，以及服务器没有执行的条件（和本机缓存）用的逐行判断。
//! 后端和演示服务器共用，演示服务器因此不依赖客户端。

use crate::error::{AppError, ErrorCode};
use crate::mail_time::epoch_seconds;
use chrono::NaiveDate;
use serde::Serialize;
use serde_json::Value;

/// 已校验的筛选条件；未知键被丢弃。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SearchFilters {
    /// 发件人地址子串。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// 收件人地址子串。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// 往来邮件：发件人或收件人任一侧。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    /// 只在主题中匹配关键词。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub subject_only: bool,
    /// `YYYY-MM-DD`，含当天。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// `YYYY-MM-DD`，含当天。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub attachment: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub flagged: bool,
}

/// 被判断的一行（缓存行、服务器摘要或存档行都能借出这个视图）。
#[derive(Clone, Copy, Debug, Default)]
pub struct Row<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub subject: &'a str,
    /// Unix 秒；无日期为 0。
    pub ts: i64,
    pub folder_id: &'a str,
    pub attached: bool,
    pub read: bool,
    pub flagged: bool,
}

impl SearchFilters {
    /// 页面送来的 JSON → 已校验的条件；格式错误返回 `INVALID_SEARCH`。
    pub fn parse(value: &Value) -> Result<Self, AppError> {
        let invalid = || AppError::new(ErrorCode::InvalidSearch);
        let get = |k: &str| value.get(k);
        let mut f = Self::default();
        for (key, slot) in [
            ("from", &mut f.from),
            ("to", &mut f.to),
            ("with", &mut f.with),
        ] {
            if let Some(Value::String(text)) = get(key)
                && !text.trim().is_empty()
            {
                if text.chars().count() > 200 {
                    return Err(invalid());
                }
                *slot = Some(text.trim().to_owned());
            }
        }
        f.subject_only = get("scope").and_then(Value::as_str) == Some("subject");
        for (key, slot) in [("since", &mut f.since), ("until", &mut f.until)] {
            if let Some(v) = get(key).filter(|v| py_truthy(v)) {
                let text = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                NaiveDate::parse_from_str(&text, "%Y-%m-%d").map_err(|_| invalid())?;
                *slot = Some(text);
            }
        }
        if let (Some(s), Some(u)) = (&f.since, &f.until)
            && s > u
        {
            return Err(invalid());
        }
        match get("folder") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if s.is_empty() => {}
            Some(Value::String(s)) => f.folder = Some(s.clone()),
            Some(other) => f.folder = Some(other.to_string()),
        }
        f.attachment = get("attachment") == Some(&Value::Bool(true));
        f.unread = get("unread") == Some(&Value::Bool(true));
        f.flagged = get("flagged") == Some(&Value::Bool(true));
        Ok(f)
    }

    /// 是否有任何条件。
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// 逐行判断：服务器没有执行的条件（和本机缓存）。
    pub fn matches(&self, query: &str, row: &Row<'_>) -> bool {
        let fold = |s: &str| s.to_lowercase();
        let sender = fold(row.from);
        let rcpt = fold(row.to);
        let since = self.since.as_deref().map(epoch_seconds);
        let until = self.until.as_deref().map(|d| epoch_seconds(d) + 86_400);
        let contains = |hay: &str, needle: &Option<String>| {
            needle.as_ref().is_none_or(|n| hay.contains(&fold(n)))
        };
        let subject = fold(row.subject);
        contains(&sender, &self.from)
            && contains(&rcpt, &self.to)
            && contains(&format!("{sender} {rcpt}"), &self.with)
            && (!self.subject_only || fold(query).split_whitespace().all(|t| subject.contains(t)))
            && since.is_none_or(|s| row.ts >= s)
            && until.is_none_or(|u| row.ts < u)
            && self.folder.as_ref().is_none_or(|f| row.folder_id == f)
            && (!self.attachment || row.attached)
            && (!self.unread || !row.read)
            && (!self.flagged || row.flagged)
    }
}

fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_validates_and_drops_unknown() {
        let f = SearchFilters::parse(&json!({"from":" alice ","bogus":1,"since":"2026-10-01","until":"2026-10-31","unread":true,"flagged":"yes"}))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(f.from.as_deref(), Some("alice"));
        assert!(f.unread && !f.flagged);
        let bad = |v| SearchFilters::parse(&v).map_err(|e| e.code);
        assert_eq!(
            bad(json!({"since":"2026-13-01"})),
            Err(ErrorCode::InvalidSearch)
        );
        assert_eq!(
            bad(json!({"since":"2026-10-02","until":"2026-10-01"})),
            Err(ErrorCode::InvalidSearch)
        );
        assert_eq!(
            bad(json!({"from":"x".repeat(201)})),
            Err(ErrorCode::InvalidSearch)
        );
        assert!(
            SearchFilters::parse(&json!({}))
                .map(|f| f.is_empty())
                .unwrap_or(false)
        );
    }

    #[test]
    fn matches_rows() {
        let f = SearchFilters::parse(
            &json!({"with":"bob","since":"2026-10-17","until":"2026-10-17","scope":"subject"}),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let row = Row {
            from: "Bob <bob@x.com>",
            to: "me@x.com",
            subject: "Budget Plan v2",
            ts: epoch_seconds("2026-10-17 23:59:59"),
            ..Row::default()
        };
        assert!(f.matches("budget plan", &row));
        assert!(!f.matches("budget memo", &row));
        assert!(!f.matches(
            "",
            &Row {
                ts: epoch_seconds("2026-10-18 00:00:00"),
                ..row
            }
        ));
    }
}
