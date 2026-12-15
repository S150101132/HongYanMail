//! Coremail 的扩展 JSON：普通 JSON 加 `!!date 'YYYY-MM-DD HH:MM:SS'` 记号。只做文本替换，从不执行代码。

use hy_core::{AppError, ErrorCode};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""(?:\\.|[^"\\])*"|!!date\s+'(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})'|!!date"#).expect("static regex")
});

/// 解码响应文本；字符串里的 `!!date` 原样保留，字符串外不带合法日期的 `!!date` 视为无效响应。
pub fn decode(source: &str) -> Result<Value, AppError> {
    let invalid = || AppError::new(ErrorCode::InvalidResponse);
    let text = if source.contains("!!date") {
        let mut out = String::with_capacity(source.len());
        let mut last = 0;
        for caps in TOKEN.captures_iter(source) {
            let whole = caps.get(0).ok_or_else(invalid)?;
            out.push_str(&source[last..whole.start()]);
            if whole.as_str().starts_with('"') {
                out.push_str(whole.as_str());
            } else {
                let date = caps.get(1).ok_or_else(invalid)?;
                out.push('"');
                out.push_str(date.as_str());
                out.push('"');
            }
            last = whole.end();
        }
        out.push_str(&source[last..]);
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    serde_json::from_str(&text).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_tokens_outside_strings_only() {
        let source =
            r#"{"date":!!date '2026-10-15 12:34:56',"text":"literal !!date '2020-01-01 00:00:00' and \" quote"}"#;
        let v = decode(source).unwrap_or_default();
        assert_eq!(v["date"], "2026-10-15 12:34:56");
        assert_eq!(v["text"], "literal !!date '2020-01-01 00:00:00' and \" quote");
    }

    #[test]
    fn bare_token_or_garbage_is_invalid() {
        assert_eq!(decode(r#"{"d":!!date}"#).map_err(|e| e.code), Err(ErrorCode::InvalidResponse));
        assert_eq!(decode("not json").map_err(|e| e.code), Err(ErrorCode::InvalidResponse));
    }
}
