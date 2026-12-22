//! 诊断事件的固定结构：任意 URL、载荷、身份和异常文字都不会通过。

use serde_json::{Map, Value};
use std::io::Write;
use std::path::Path;

const OPERATIONS: &[&str] = &[
    "login",
    "list_folders",
    "list_messages",
    "fetch_mime",
    "save_draft",
    "request_send",
    "reconcile",
    "decrypt",
    "encrypt",
    "startup",
    "shutdown",
];

fn is_token(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 只保留白名单字段和合法取值。
pub fn sanitize_event(event: &Value) -> Value {
    let mut out = Map::new();
    if let Some(op) = event.get("operation").and_then(Value::as_str)
        && OPERATIONS.contains(&op)
    {
        out.insert("operation".into(), op.into());
    }
    for name in ["operation_id", "error_code", "capability"] {
        if let Some(v) = event.get(name).and_then(Value::as_str)
            && is_token(v)
        {
            out.insert(name.into(), v.into());
        }
    }
    if let Some(n) = event.get("elapsed_ms").filter(|v| v.is_number())
        && n.as_f64().is_some_and(|ms| (0.0..=86_400_000.0).contains(&ms))
    {
        out.insert("elapsed_ms".into(), n.clone());
    }
    Value::Object(out)
}

/// 诊断记录一个文件最多多大；满了改名为 `.old`，只留上一份。
const LOG_LIMIT: u64 = 1024 * 1024;

/// 在诊断记录里加一行，前面写上时间；写不了就算了。`line` 只能有方法名、步骤、固定错误码和个数，不能有邮件内容、
/// 地址、网址或异常文字。
pub fn append(file: &Path, line: &str) {
    if file.metadata().is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::rename(file, file.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = f.write_all(format!("{now} {line}\n").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_fixed_fields_pass() {
        let e =
            sanitize_event(&json!({"operation":"login","error_code":"AUTH_REJECTED","url":"https://x","elapsed_ms":12,
                                        "operation_id":"has space","capability":"x".repeat(65)}));
        assert_eq!(e, json!({"operation":"login","error_code":"AUTH_REJECTED","elapsed_ms":12}));
        assert_eq!(sanitize_event(&json!({"operation":"rm -rf","elapsed_ms":-1})), json!({}));
    }
}
