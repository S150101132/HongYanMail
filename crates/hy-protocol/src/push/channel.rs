//! 一条推送连接：轮询握手、升级到 WebSocket，然后逐个读 Engine.IO 报文。

use super::config::Credentials;
use super::packets::{EIO_OPEN, Handshake, PushError, PushResult, decode_polling_payload, parse_eio, parse_open};
use crate::http::{Client, Failure, Method, Request};
use serde_json::Value;
use std::sync::Arc;
use url::Url;

pub const SOCKET_PATH: &str = "/socket.io/1/";
const MAX_HANDSHAKE: u64 = 64 * 1024;
const PROBE_TIMEOUT: f64 = 15.0;

/// 已升级的 WebSocket（只收发文本）。`recv_text` 读超时（约 1 秒）返回 `None`；ping 由实现自行回应。
pub trait Socket: Send {
    fn send_text(&mut self, text: &str) -> PushResult<()>;
    fn recv_text(&mut self) -> PushResult<Option<String>>;
    fn close(&mut self);
}

/// 建立到 `wss://host:port/path` 的 WebSocket（带 Cookie 头）。
pub trait Connect: Send + Sync {
    fn connect(&self, host: &str, port: u16, path: &str, cookie: &str) -> PushResult<Box<dyn Socket>>;
}

/// 单调时钟（秒）。测试里换成可控时钟。
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

pub fn monotonic() -> Clock {
    let start = std::time::Instant::now();
    Arc::new(move || start.elapsed().as_secs_f64())
}

pub(crate) struct Channel {
    pub handshake: Handshake,
    pub socket: Box<dyn Socket>,
}

fn origin(url: &str) -> PushResult<(String, u16)> {
    let u = Url::parse(url).map_err(|_| PushError::UnsafeOrigin)?;
    let host = u.host_str().filter(|h| !h.is_empty()).ok_or(PushError::UnsafeOrigin)?;
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return Err(PushError::UnsafeOrigin);
    }
    Ok((host.to_ascii_lowercase(), u.port().unwrap_or(443)))
}

impl Channel {
    /// 握手并升级。返回连接和轮询阶段已收到的其余报文（通常是 Socket.IO CONNECT `40`），先重放它们。
    pub fn open(
        creds: &Credentials,
        http: &dyn Client,
        connector: &dyn Connect,
        clock: &Clock,
        now_ms: i64,
        stopped: &dyn Fn() -> bool,
    ) -> PushResult<(Self, Vec<String>)> {
        let (host, port) = origin(&creds.origin)?;
        let authority = if port == 443 { host.clone() } else { format!("{host}:{port}") };
        let url = format!("https://{authority}{SOCKET_PATH}?t={now_ms}&EIO=3&transport=polling");
        let request = Request {
            method: Method::Get,
            url,
            headers: vec![("Cookie".into(), creds.cookie.clone()), ("Accept".into(), "*/*".into())],
            body: Vec::new(),
        };
        // HTTP 客户端不跟随重定向：任何跳转都算握手被拒，不会离开这个来源。
        let response = http.send(&request, MAX_HANDSHAKE + 1).map_err(|f| match f {
            Failure::TooLarge => PushError::Protocol,
            Failure::Tls | Failure::Network => PushError::Network,
        })?;
        match response.status {
            200 => {}
            401 | 403 => return Err(PushError::AuthRejected),
            _ => return Err(PushError::HandshakeRejected),
        }
        if response.body.len() as u64 > MAX_HANDSHAKE {
            return Err(PushError::Protocol);
        }
        let packets = decode_polling_payload(&response.body)?;
        let first = packets.first().ok_or(PushError::Protocol)?;
        let (kind, data) = parse_eio(first)?;
        if kind != EIO_OPEN {
            return Err(PushError::HandshakeRejected);
        }
        let handshake = parse_open(data)?;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("EIO", "3")
            .append_pair("transport", "websocket")
            .append_pair("sid", &handshake.sid)
            .finish();
        let path = format!("{SOCKET_PATH}websocket/?{query}");
        let mut socket = connector.connect(&host, port, &path, &creds.cookie)?;
        socket.send_text("2probe")?;
        let deadline = clock() + PROBE_TIMEOUT;
        // 每一轮都检查期限和停止：服务器不停发别的报文也不会卡住。
        loop {
            if socket.recv_text()?.is_some_and(|t| t == "3probe") {
                break;
            }
            if stopped() {
                socket.close();
                return Err(PushError::Stopped);
            }
            if clock() > deadline {
                socket.close();
                return Err(PushError::Timeout);
            }
        }
        socket.send_text("5")?;
        Ok((Self { handshake, socket }, packets[1..].to_vec()))
    }

    pub fn emit(&mut self, name: &str, data: &Value) -> PushResult<()> {
        let text = serde_json::to_string(&serde_json::json!([name, data])).map_err(|_| PushError::Protocol)?;
        self.socket.send_text(&format!("42{text}"))
    }
}
