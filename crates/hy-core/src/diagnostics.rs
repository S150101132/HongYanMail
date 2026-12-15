//! 诊断事件的固定结构：任意 URL、载荷、身份和异常文字都不会通过。

use serde_json::{Map, Value};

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
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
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
        && n.as_f64()
            .is_some_and(|ms| (0.0..=86_400_000.0).contains(&ms))
    {
        out.insert("elapsed_ms".into(), n.clone());
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_fixed_fields_pass() {
        let e = sanitize_event(
            &json!({"operation":"login","error_code":"AUTH_REJECTED","url":"https://x","elapsed_ms":12,
                                        "operation_id":"has space","capability":"x".repeat(65)}),
        );
        assert_eq!(
            e,
            json!({"operation":"login","error_code":"AUTH_REJECTED","elapsed_ms":12})
        );
        assert_eq!(
            sanitize_event(&json!({"operation":"rm -rf","elapsed_ms":-1})),
            json!({})
        );
    }
}
