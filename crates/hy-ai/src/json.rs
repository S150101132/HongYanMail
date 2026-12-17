//! 模型回答里的 JSON 对象：去掉 ``` 围栏，取第一个 `{` 到最后一个 `}`。原系统 6 个变体的唯一实现。

use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value};

pub fn object(content: &str) -> AppResult<Map<String, Value>> {
    let bad = || AppError::new(ErrorCode::AiBadResponse);
    let (start, end) = (content.find('{').ok_or_else(bad)?, content.rfind('}').ok_or_else(bad)?);
    if end < start {
        return Err(bad());
    }
    match serde_json::from_str(&content[start..=end]) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(bad()),
    }
}

/// 一行文字：连续空白合成一个空格，最多 `limit` 个字符；不是字符串就是空的。
pub fn line(value: Option<&Value>, limit: usize) -> String {
    value.and_then(Value::as_str).map(|s| hy_core::text::squash(s, limit)).unwrap_or_default()
}

/// 字符串列表（单个字符串也算一项）；空项去掉，最多 `count` 项。不是列表报错。
pub fn lines(value: Option<&Value>, limit: usize, count: usize) -> AppResult<Vec<String>> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(s)) => vec![Value::String(s.clone())],
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return Err(ErrorCode::AiBadResponse.into()),
    };
    Ok(items.iter().map(|i| line(Some(i), limit)).filter(|s| !s.is_empty()).take(count).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_object() {
        assert!(object("```json\n{\"a\": 1}\n```").is_ok());
        assert!(object("前言 {\"a\": {\"b\": 2}} 后记").is_ok());
        assert!(object("[1, 2]").is_err());
        assert!(object("} {").is_err());
        assert!(object("{bad}").is_err());
    }
}
