//! OpenAI 兼容的对话客户端（默认 DeepSeek；Google Gemini 走它的 OpenAI 兼容地址）。
//!
//! 只有固定错误码离开这个 crate：服务器返回的正文和错误文字从不外传。只用 HTTPS、不跟随重定向
//! （重定向可能把密钥带到别处）。HTTP 栈与协议层相同（ureq + SChannel，ADR-0002）。

mod client;
mod http;

pub use client::{
    ChatClient, DEFAULT_BASE_URL, DEFAULT_MODEL, GEMINI_BASE_URL, GEMINI_MODEL, Reply, ToolCall, Usage, check_base_url,
    check_key, check_model,
};
pub use http::{Failure, Http, UreqHttp};
