//! 用脚本化的 HTTP 测：错误码映射、重试、工具调用、流式、模型列表。

use hy_core::ErrorCode;
use hy_llm::{ChatClient, Failure, Http};
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::sync::{Arc, Mutex};

type Seen = Vec<(String, String, Value)>;
type Answer = Result<(u16, Vec<u8>), Failure>;

#[derive(Default)]
struct Script {
    answers: Mutex<Vec<Answer>>,
    seen: Mutex<Seen>,
}

impl Http for Script {
    fn send(
        &self,
        method: &str,
        url: &str,
        _: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<(u16, Box<dyn Read + Send>), Failure> {
        let body = body.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(Value::Null);
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).push((method.into(), url.into(), body));
        let next = self.answers.lock().unwrap_or_else(|e| e.into_inner()).remove(0);
        next.map(|(s, b)| (s, Box::new(Cursor::new(b)) as Box<dyn Read + Send>))
    }
}

fn client(base: &str, model: &str, answers: Vec<Answer>) -> (ChatClient, Arc<Script>) {
    let script = Arc::new(Script { answers: Mutex::new(answers), ..Script::default() });
    let c = ChatClient::new(base, model, "sk-test-key-123", script.clone())
        .unwrap_or_else(|e| panic!("{e}"))
        .with_retry(2, Arc::new(|_| {}));
    (c, script)
}

fn ok(body: &Value) -> Answer {
    Ok((200, body.to_string().into_bytes()))
}

fn msgs() -> Vec<Value> {
    vec![json!({"role": "user", "content": "hi"})]
}

#[test]
fn settings_are_checked() {
    assert!(hy_llm::check_base_url("http://api.deepseek.com").is_err());
    assert!(hy_llm::check_base_url("https://u:p@api.x.com").is_err());
    assert!(hy_llm::check_base_url("https://@api.x.com").is_err());
    assert!(hy_llm::check_base_url("https://api.x\t.com").is_err());
    assert!(hy_llm::check_base_url("https://api.x.com/?a=1").is_err());
    assert_eq!(hy_llm::check_base_url(" https://api.x.com/v1/ ").ok().as_deref(), Some("https://api.x.com/v1"));
    assert!(hy_llm::check_model("bad model").is_err());
    assert!(hy_llm::check_key("short").is_err());
    assert!(hy_llm::check_key("has space inside").is_err());
}

#[test]
fn deepseek_turns_thinking_off_and_gemini_gets_room() {
    let reply = json!({"choices": [{"message": {"content": "答"}}], "usage": {"prompt_tokens": 3, "completion_tokens": 2, "prompt_cache_hit_tokens": 1}});
    let (c, s) = client("https://api.deepseek.com", "deepseek-chat", vec![ok(&reply)]);
    let (text, usage) = c.chat(&msgs(), 100, true, 0.0).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(text, "答");
    assert_eq!((usage.total_tokens, usage.cached_tokens), (5, 1));
    let body = &s.seen.lock().unwrap_or_else(|e| e.into_inner())[0].2;
    assert_eq!(body["thinking"]["type"], "disabled");
    assert_eq!(body["response_format"]["type"], "json_object");
    assert_eq!(body["max_tokens"], 100);

    let (c, s) = client(hy_llm::GEMINI_BASE_URL, "gemini-flash-latest", vec![ok(&reply)]);
    let _ = c.chat(&msgs(), 100, false, 0.3);
    let body = &s.seen.lock().unwrap_or_else(|e| e.into_inner())[0].2;
    assert_eq!(body["reasoning_effort"], "low");
    assert_eq!(body["max_tokens"], 2148);
    assert!(body.get("thinking").is_none());
}

#[test]
fn status_codes_become_fixed_codes_and_only_429_5xx_retry() {
    let cases: Vec<(u16, &str, ErrorCode)> = vec![
        (401, "", ErrorCode::AiAuthFailed),
        (402, "", ErrorCode::AiQuota),
        (400, "API key not valid", ErrorCode::AiAuthFailed),
        (400, "maximum context length", ErrorCode::AiContextTooLong),
        (413, "", ErrorCode::AiContextTooLong),
        (400, "nope", ErrorCode::AiBadResponse),
        (404, "", ErrorCode::AiNotFound),
        (302, "", ErrorCode::AiNotFound),
    ];
    for (status, body, code) in cases {
        let (c, s) = client("https://api.x.com", "m", vec![Ok((status, body.as_bytes().to_vec()))]);
        assert_eq!(c.chat(&msgs(), 10, false, 0.3).err().map(|e| e.code), Some(code), "{status}");
        assert_eq!(s.seen.lock().unwrap_or_else(|e| e.into_inner()).len(), 1, "no retry for {status}");
    }
    let reply = json!({"choices": [{"message": {"content": "ok"}}]});
    let (c, s) = client("https://api.x.com", "m", vec![Ok((429, vec![])), Ok((503, vec![])), ok(&reply)]);
    assert!(c.chat(&msgs(), 10, false, 0.3).is_ok());
    assert_eq!(s.seen.lock().unwrap_or_else(|e| e.into_inner()).len(), 3);
    let (c, _) = client("https://api.x.com", "m", vec![Ok((500, vec![])), Ok((500, vec![])), Ok((500, vec![]))]);
    assert_eq!(c.chat(&msgs(), 10, false, 0.3).err().map(|e| e.code), Some(ErrorCode::AiUnavailable));
    let (c, _) = client("https://api.x.com", "m", vec![Err(Failure::Tls)]);
    assert_eq!(c.chat(&msgs(), 10, false, 0.3).err().map(|e| e.code), Some(ErrorCode::TlsError));
    let (c, _) = client("https://api.x.com", "m", vec![Err(Failure::Timeout)]);
    assert_eq!(c.chat(&msgs(), 10, false, 0.3).err().map(|e| e.code), Some(ErrorCode::AiTimeout));
}

#[test]
fn tool_calls_keep_gemini_signature_and_reject_bad_shapes() {
    let reply = json!({"choices": [{"message": {"content": null, "tool_calls": [
        {"id": "c1", "function": {"name": "search_mail", "arguments": ""}, "extra_content": {"google": {"thought_signature": "x"}}}
    ]}}]});
    let (c, _) = client("https://api.x.com", "m", vec![ok(&reply)]);
    let tools = [json!({"type": "function"})];
    let (r, _) = c.complete(&msgs(), Some(&tools), 10, false, 0.3).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r.tool_calls.len(), 1);
    assert_eq!(r.tool_calls[0].arguments, "{}");
    assert!(r.tool_calls[0].extra.is_some());
    let bad = json!({"choices": [{"message": {"content": "", "tool_calls": [{"id": "", "function": {"name": "x"}}]}}]});
    let empty = json!({"choices": [{"message": {"content": "  "}}]});
    for b in [bad, empty, json!({"choices": []}), json!({"choices": [{"message": {"content": 3}}]})] {
        let (c, _) = client("https://api.x.com", "m", vec![ok(&b)]);
        assert_eq!(c.complete(&msgs(), None, 10, false, 0.3).err().map(|e| e.code), Some(ErrorCode::AiBadResponse));
    }
}

fn sse(parts: &[&str]) -> Vec<u8> {
    parts.iter().map(|p| format!("data: {p}\n\n")).collect::<String>().into_bytes()
}

#[test]
fn stream_delivers_pieces_and_cancels() {
    let body = sse(&[
        r#"{"choices":[{"delta":{"content":"你"}}]}"#,
        r#"{"choices":[{"delta":{"content":"好"}}]}"#,
        r#"{"choices":[],"usage":{"total_tokens":9}}"#,
        "[DONE]",
    ]);
    let (c, _) = client("https://api.x.com", "m", vec![Ok((200, body.clone()))]);
    let mut got = String::new();
    let (text, tokens) = c.stream(&msgs(), &mut |d| got.push_str(d), &|| false, 10).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((text.as_str(), got.as_str(), tokens), ("你好", "你好", 9));

    let (c, _) = client("https://api.x.com", "m", vec![Ok((200, body))]);
    let count = std::cell::Cell::new(0);
    let r = c.stream(&msgs(), &mut |_| count.set(count.get() + 1), &|| count.get() >= 1, 10);
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::AiCancelled));

    // 文字已经出来后中断：不重试（否则会重复），报不可用。
    let cut = sse(&[r#"{"choices":[{"delta":{"content":"半"}}]}"#]);
    let (c, s) = client("https://api.x.com", "m", vec![Ok((200, cut))]);
    let r = c.stream(&msgs(), &mut |_| {}, &|| false, 10);
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::AiUnavailable));
    assert_eq!(s.seen.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
}

#[test]
fn gemini_models_drop_non_chat_entries() {
    let list = json!({"data": [
        {"id": "models/gemini-flash-latest"}, {"id": "models/text-embedding-004"}, {"id": "models/imagen-3"},
        {"id": "models/gemma-3-27b"}, {"id": "models/gemini-2.5-pro"}, {"id": 5}
    ]});
    let (c, s) = client(hy_llm::GEMINI_BASE_URL, "gemini-flash-latest", vec![ok(&list)]);
    assert_eq!(c.models().unwrap_or_else(|e| panic!("{e}")), ["gemini-2.5-pro", "gemini-flash-latest"]);
    assert_eq!(s.seen.lock().unwrap_or_else(|e| e.into_inner())[0].0, "GET");
    let (c, _) = client(
        "https://api.deepseek.com",
        "deepseek-chat",
        vec![ok(&json!({"data": [{"id": "deepseek-chat"}, {"id": "bad name"}]}))],
    );
    assert_eq!(c.models().unwrap_or_else(|e| panic!("{e}")), ["deepseek-chat"]);
}
