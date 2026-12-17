//! 对话、工具调用、流式回答、模型列表。

use crate::http::{Failure, Http};
use hy_core::{AppError, AppResult, ErrorCode};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
pub const DEFAULT_MODEL: &str = "deepseek-chat";
const GEMINI_HOST: &str = "generativelanguage.googleapis.com";
/// Google 的 OpenAI 兼容地址。
pub const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai";
/// Google 对当前 Flash 模型的别名。
pub const GEMINI_MODEL: &str = "gemini-flash-latest";
/// Gemini 的思考也计入 max_tokens，给它留出空间。
const GEMINI_THINKING_ROOM: u32 = 2048;
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;

static MODEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:/-]{0,79}$").unwrap_or_else(|e| panic!("{e}")));
/// Gemini 的 /models 里不能在这里对话的条目。
static NOT_CHAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[-_/.])(?:embed\w*|image|imagen|tts|audio|live|veo|aqa|gemma)(?:$|[-_/.\d])")
        .unwrap_or_else(|e| panic!("{e}"))
});

fn invalid_settings() -> AppError {
    AppError::new(ErrorCode::InvalidAiSettings)
}

/// 服务地址：https、有主机名、不带查询/片段/用户信息；去掉结尾斜杠。
pub fn check_base_url(value: &str) -> AppResult<String> {
    let value = value.trim().trim_end_matches('/');
    // 解析器会悄悄去掉控制字符；地址里的 @ 一律不收（原版看整个 netloc）。
    let authority = value.split_once("://").map_or(value, |(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
    if value.bytes().any(|b| b <= 0x20 || b == 0x7f) || authority.contains('@') {
        return Err(invalid_settings());
    }
    let url = url::Url::parse(value).map_err(|_| invalid_settings())?;
    if url.scheme() != "https"
        || url.host_str().is_none_or(str::is_empty)
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid_settings());
    }
    Ok(value.to_owned())
}

pub fn check_model(value: &str) -> AppResult<String> {
    let value = value.trim();
    if MODEL_RE.is_match(value) { Ok(value.to_owned()) } else { Err(invalid_settings()) }
}

/// 密钥：8–512 个可见 ASCII 字符。
pub fn check_key(value: &str) -> AppResult<String> {
    let value = value.trim();
    if (8..=512).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        Ok(value.to_owned())
    } else {
        Err(invalid_settings())
    }
}

/// 用量（DeepSeek、OpenAI、Gemini 的字段统一）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    pub fn from_response(value: &Value) -> Self {
        let Some(u) = value.get("usage").filter(|u| u.is_object()) else {
            return Self::default();
        };
        let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
        let prompt_tokens = n(u.get("prompt_tokens"));
        let completion_tokens = n(u.get("completion_tokens"));
        let total = n(u.get("total_tokens"));
        let cached = n(u.get("prompt_cache_hit_tokens"))
            .max(n(u.get("prompt_tokens_details").and_then(|d| d.get("cached_tokens"))));
        Self {
            prompt_tokens,
            completion_tokens,
            cached_tokens: cached,
            total_tokens: if total > 0 { total } else { prompt_tokens + completion_tokens },
        }
    }
}

/// 模型要求调用的一个工具。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON 文本。
    pub arguments: String,
    /// Gemini 3+ 要求把 thought_signature 原样带回。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Reply {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
}

/// 状态码 → 固定错误码。400 类看一眼正文挑代码（从不显示）：Gemini 对错误密钥回 400。
fn http_code(status: u16, body: &mut dyn Read) -> ErrorCode {
    match status {
        401 | 403 => ErrorCode::AiAuthFailed,
        402 => ErrorCode::AiQuota,
        429 => ErrorCode::AiRateLimited,
        500.. => ErrorCode::AiUnavailable,
        400 | 413 | 422 => {
            let mut raw = Vec::new();
            let _ = body.take(65536).read_to_end(&mut raw);
            let text = String::from_utf8_lossy(&raw).to_lowercase();
            if text.contains("api key") || text.contains("api_key") {
                ErrorCode::AiAuthFailed
            } else if status == 413 || text.contains("context") || text.contains("too long") {
                ErrorCode::AiContextTooLong
            } else {
                ErrorCode::AiBadResponse
            }
        }
        // 3xx、404、405：地址或模型不是 API。
        _ => ErrorCode::AiNotFound,
    }
}

fn failure(f: Failure) -> AppError {
    AppError::new(match f {
        Failure::Tls => ErrorCode::TlsError,
        Failure::Timeout => ErrorCode::AiTimeout,
        Failure::Network => ErrorCode::NetworkError,
    })
}

fn read_failure(e: &std::io::Error) -> AppError {
    AppError::new(if e.kind() == std::io::ErrorKind::TimedOut { ErrorCode::AiTimeout } else { ErrorCode::NetworkError })
}

fn bad() -> AppError {
    AppError::new(ErrorCode::AiBadResponse)
}

/// 429 和 5xx 重试；401/402 不重试。
fn retryable(code: ErrorCode) -> bool {
    matches!(code, ErrorCode::AiRateLimited | ErrorCode::AiUnavailable)
}

pub type Sleep = Arc<dyn Fn(Duration) + Send + Sync>;

pub struct ChatClient {
    base_url: String,
    model: String,
    key: String,
    http: Arc<dyn Http>,
    retries: u32,
    sleep: Sleep,
    gemini: bool,
    extra: serde_json::Map<String, Value>,
    room: u32,
}

impl std::fmt::Debug for ChatClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 密钥不进日志。
        f.debug_struct("ChatClient")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl ChatClient {
    pub fn new(base_url: &str, model: &str, key: &str, http: Arc<dyn Http>) -> AppResult<Self> {
        let base_url = check_base_url(base_url)?;
        let model = check_model(model)?;
        let key = check_key(key)?;
        let host =
            url::Url::parse(&base_url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
        let gemini = host == GEMINI_HOST;
        let mut extra = serde_json::Map::new();
        let mut room = 0;
        // DeepSeek 默认会思考，思考会用完下面不大的 max_tokens，关掉；其他服务可能不认这个字段。
        // Gemini 2.5 Pro / 3 / 4 关不掉思考：让它少想一点并留出空间（Gemma 不思考）。
        if host == "deepseek.com" || host.ends_with(".deepseek.com") {
            extra.insert("thinking".into(), json!({"type": "disabled"}));
        } else if gemini && model.starts_with("gemini") {
            extra.insert("reasoning_effort".into(), json!("low"));
            room = GEMINI_THINKING_ROOM;
        }
        Ok(Self { base_url, model, key, http, retries: 2, sleep: Arc::new(std::thread::sleep), gemini, extra, room })
    }

    /// 测试用：重试间隔与次数。
    pub fn with_retry(mut self, retries: u32, sleep: Sleep) -> Self {
        self.retries = retries;
        self.sleep = sleep;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn body(
        &self,
        messages: &[Value],
        max_tokens: u32,
        temperature: f64,
        stream: bool,
    ) -> serde_json::Map<String, Value> {
        let mut body = serde_json::Map::new();
        body.insert("model".into(), json!(self.model));
        body.insert("messages".into(), json!(messages));
        body.insert("max_tokens".into(), json!(max_tokens + self.room));
        body.insert("temperature".into(), json!(temperature));
        body.insert("stream".into(), json!(stream));
        if stream {
            body.insert("stream_options".into(), json!({"include_usage": true}));
        }
        body.extend(self.extra.clone());
        body
    }

    fn open(&self, data: &[u8], accept: &str) -> AppResult<Box<dyn Read + Send>> {
        let auth = format!("Bearer {}", self.key);
        let url = format!("{}/chat/completions", self.base_url);
        let headers = [("Content-Type", "application/json"), ("Accept", accept), ("Authorization", auth.as_str())];
        let (status, mut body) = self.http.send("POST", &url, &headers, Some(data)).map_err(failure)?;
        if status != 200 {
            return Err(http_code(status, &mut body).into());
        }
        Ok(body)
    }

    fn with_retries<T>(&self, mut attempt: impl FnMut() -> AppResult<T>) -> AppResult<T> {
        let mut n = 0;
        loop {
            match attempt() {
                Err(e) if retryable(e.code) && n < self.retries => {
                    (self.sleep)(Duration::from_secs(1 << n));
                    n += 1;
                }
                other => return other,
            }
        }
    }

    /// 只要文字的回答。`temperature` 为 0 时同样的输入答案不变。
    pub fn chat(
        &self,
        messages: &[Value],
        max_tokens: u32,
        json_mode: bool,
        temperature: f64,
    ) -> AppResult<(String, Usage)> {
        let (reply, usage) = self.complete(messages, None, max_tokens, json_mode, temperature)?;
        if reply.content.trim().is_empty() {
            return Err(bad());
        }
        Ok((reply.content, usage))
    }

    /// 回答，或模型要调用的工具。
    pub fn complete(
        &self,
        messages: &[Value],
        tools: Option<&[Value]>,
        max_tokens: u32,
        json_mode: bool,
        temperature: f64,
    ) -> AppResult<(Reply, Usage)> {
        let mut body = self.body(messages, max_tokens, temperature, false);
        if json_mode {
            body.insert("response_format".into(), json!({"type": "json_object"}));
        }
        if let Some(t) = tools.filter(|t| !t.is_empty()) {
            body.insert("tools".into(), json!(t));
        }
        let data = serde_json::to_vec(&body).map_err(|_| AppError::new(ErrorCode::InvalidRequest))?;
        self.with_retries(|| self.post(&data))
    }

    fn post(&self, data: &[u8]) -> AppResult<(Reply, Usage)> {
        let mut raw = Vec::new();
        self.open(data, "application/json")?
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut raw)
            .map_err(|e| read_failure(&e))?;
        if raw.len() as u64 > MAX_RESPONSE {
            return Err(bad());
        }
        let value: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
        let message = value.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("message")).ok_or_else(bad)?;
        let content = match message.get("content") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Err(bad()),
        };
        let mut calls = Vec::new();
        if let Some(list) = message.get("tool_calls").filter(|v| !v.is_null()) {
            for c in list.as_array().ok_or_else(bad)? {
                let text = |v: Option<&Value>| v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
                let function = c.get("function");
                let arguments = match function.and_then(|f| f.get("arguments")) {
                    None | Some(Value::Null) => "{}".to_owned(),
                    Some(Value::String(s)) if s.is_empty() => "{}".to_owned(),
                    Some(Value::String(s)) => s.clone(),
                    Some(_) => return Err(bad()),
                };
                calls.push(ToolCall {
                    id: text(c.get("id")).ok_or_else(bad)?,
                    name: text(function.and_then(|f| f.get("name"))).ok_or_else(bad)?,
                    arguments,
                    extra: c.get("extra_content").filter(|v| v.is_object()).cloned(),
                });
            }
        }
        if content.trim().is_empty() && calls.is_empty() {
            return Err(bad());
        }
        Ok((Reply { content, tool_calls: calls }, Usage::from_response(&value)))
    }

    /// 流式回答：每段文字到达就交给 `on_delta`。只在还没收到文字时重试；`cancelled()` 在段与段之间检查。
    pub fn stream(
        &self,
        messages: &[Value],
        on_delta: &mut dyn FnMut(&str),
        cancelled: &dyn Fn() -> bool,
        max_tokens: u32,
    ) -> AppResult<(String, u64)> {
        let data = serde_json::to_vec(&self.body(messages, max_tokens, 0.3, true))
            .map_err(|_| AppError::new(ErrorCode::InvalidRequest))?;
        let mut parts = String::new();
        let mut n = 0;
        loop {
            match self.stream_once(&data, on_delta, cancelled, &mut parts) {
                Err(e) if parts.is_empty() && retryable(e.code) && n < self.retries => {
                    (self.sleep)(Duration::from_secs(1 << n));
                    n += 1;
                }
                other => return other,
            }
        }
    }

    fn stream_once(
        &self,
        data: &[u8],
        on_delta: &mut dyn FnMut(&str),
        cancelled: &dyn Fn() -> bool,
        parts: &mut String,
    ) -> AppResult<(String, u64)> {
        if cancelled() {
            return Err(ErrorCode::AiCancelled.into());
        }
        let mut reader = BufReader::new(self.open(data, "text/event-stream")?.take(MAX_RESPONSE + 1));
        let (mut tokens, mut size) = (0u64, 0u64);
        let mut line = Vec::new();
        loop {
            line.clear();
            let got = reader.read_until(b'\n', &mut line).map_err(|e| read_failure(&e))?;
            if got == 0 {
                // 没有 [DONE] 就结束了。
                return Err(if parts.is_empty() { bad() } else { AppError::new(ErrorCode::AiUnavailable) });
            }
            size += got as u64;
            if size > MAX_RESPONSE {
                return Err(bad());
            }
            let text = String::from_utf8_lossy(&line);
            let Some(payload) = text.trim().strip_prefix("data:") else {
                continue; // 空行、keep-alive 注释、其他字段。
            };
            let payload = payload.trim();
            if payload == "[DONE]" {
                break;
            }
            let value: Value = serde_json::from_str(payload).map_err(|_| bad())?;
            let delta = match value
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("delta"))
                .and_then(|d| d.get("content"))
            {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => return Err(bad()),
            };
            if let Some(t) =
                value.get("usage").and_then(|u| u.get("total_tokens")).and_then(Value::as_u64).filter(|t| *t > 0)
            {
                tokens = t;
            }
            if !delta.is_empty() {
                parts.push_str(delta);
                on_delta(delta);
            }
            if cancelled() {
                return Err(ErrorCode::AiCancelled.into());
            }
        }
        if parts.trim().is_empty() {
            return Err(bad());
        }
        Ok((parts.clone(), tokens))
    }

    /// 服务商的模型 id（GET /models），排序，最多 300 个；不合规的名字去掉。
    pub fn models(&self) -> AppResult<Vec<String>> {
        let auth = format!("Bearer {}", self.key);
        let url = format!("{}/models", self.base_url);
        let headers = [("Accept", "application/json"), ("Authorization", auth.as_str())];
        let (status, mut body) = self.http.send("GET", &url, &headers, None).map_err(failure)?;
        if status != 200 {
            return Err(http_code(status, &mut body).into());
        }
        let mut raw = Vec::new();
        body.take(MAX_RESPONSE + 1).read_to_end(&mut raw).map_err(|e| read_failure(&e))?;
        if raw.len() as u64 > MAX_RESPONSE {
            return Err(bad());
        }
        let value: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
        let items = value.get("data").and_then(Value::as_array).ok_or_else(bad)?;
        let mut names: Vec<String> =
            items.iter().filter_map(|i| i.get("id").and_then(Value::as_str)).map(str::to_owned).collect();
        if self.gemini {
            // 列的是 “models/gemini-…”，还有不能对话的模型。
            names = names
                .into_iter()
                .filter(|n| !NOT_CHAT.is_match(n))
                .filter_map(|n| n.strip_prefix("models/").map(str::to_owned))
                .collect();
        }
        let mut ids: Vec<String> = names.into_iter().filter(|n| MODEL_RE.is_match(n)).collect();
        ids.sort();
        ids.dedup();
        ids.truncate(300);
        Ok(ids)
    }
}
