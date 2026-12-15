//! Engine.IO v3 / Socket.IO v2 报文。

use serde_json::Value;

/// 推送的固定失败码（不带服务器文字），也是状态回调里的 code。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    Protocol,
    HandshakeRejected,
    AuthRejected,
    UnsafeOrigin,
    Network,
    Timeout,
    Closed,
    SessionChanged,
    /// 以下三个只作为一轮连接的结束原因。
    SignedOut,
    Disabled,
    Stopped,
}

impl PushError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Protocol => "PROTOCOL",
            Self::HandshakeRejected => "HANDSHAKE_REJECTED",
            Self::AuthRejected => "AUTH_REJECTED",
            Self::UnsafeOrigin => "UNSAFE_ORIGIN",
            Self::Network => "NETWORK",
            Self::Timeout => "TIMEOUT",
            Self::Closed => "CLOSED",
            Self::SessionChanged => "SESSION_CHANGED",
            Self::SignedOut => "SIGNED_OUT",
            Self::Disabled => "DISABLED",
            Self::Stopped => "STOPPED",
        }
    }
}

pub type PushResult<T> = Result<T, PushError>;

pub const EIO_OPEN: u8 = 0;
pub const EIO_CLOSE: u8 = 1;
pub const EIO_MESSAGE: u8 = 4;
pub const SIO_CONNECT: u8 = 0;
pub const SIO_DISCONNECT: u8 = 1;
pub const SIO_EVENT: u8 = 2;
pub const SIO_ERROR: u8 = 4;
pub const SIO_BINARY_EVENT: u8 = 5;
const SIO_BINARY_ACK: u8 = 6;

fn kind(c: Option<char>) -> PushResult<u8> {
    match c {
        Some(c @ '0'..='6') => Ok(c as u8 - b'0'),
        _ => Err(PushError::Protocol),
    }
}

/// `"4..."` → `(4, "...")`。
pub fn parse_eio(text: &str) -> PushResult<(u8, &str)> {
    let k = kind(text.chars().next())?;
    Ok((k, &text[1..]))
}

/// 拆开 Engine.IO v3 轮询正文。文本形式 `<长度>:<报文>` 重复（长度按字符计）；
/// 二进制（XHR2）形式 `\x00<数字字节>\xff<报文>`（`\x01` 为二进制报文，丢弃）。
pub fn decode_polling_payload(raw: &[u8]) -> PushResult<Vec<String>> {
    let mut packets = Vec::new();
    if matches!(raw.first(), Some(0 | 1)) {
        let mut index = 0;
        while index < raw.len() {
            let binary = raw[index] == 1;
            if raw[index] > 1 {
                return Err(PushError::Protocol);
            }
            let end = raw[index + 1..].iter().position(|b| *b == 0xff).ok_or(PushError::Protocol)? + index + 1;
            let digits = &raw[index + 1..end];
            if digits.is_empty() || digits.len() > 9 || digits.iter().any(|d| *d > 9) {
                return Err(PushError::Protocol);
            }
            let size = digits.iter().fold(0usize, |n, d| n * 10 + usize::from(*d));
            let body = raw.get(end + 1..end + 1 + size).ok_or(PushError::Protocol)?;
            if !binary {
                packets.push(String::from_utf8(body.to_vec()).map_err(|_| PushError::Protocol)?);
            }
            index = end + 1 + size;
        }
        return Ok(packets);
    }
    let text = std::str::from_utf8(raw).map_err(|_| PushError::Protocol)?;
    let mut rest = text;
    while !rest.is_empty() {
        let colon = rest.find(':').filter(|c| *c > 0).ok_or(PushError::Protocol)?;
        let digits = &rest[..colon];
        if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() > 9 {
            return Err(PushError::Protocol);
        }
        let size: usize = digits.parse().map_err(|_| PushError::Protocol)?;
        let body = &rest[colon + 1..];
        let end = body.char_indices().nth(size).map_or(body.len(), |(i, _)| i);
        let packet = &body[..end];
        if packet.chars().count() != size {
            return Err(PushError::Protocol);
        }
        packets.push(packet.to_owned());
        rest = &body[end..];
    }
    Ok(packets)
}

/// Engine.IO 打开报文。
#[derive(Clone, PartialEq)]
pub struct Handshake {
    pub sid: String,
    pub ping_interval: f64,
    pub ping_timeout: f64,
}

impl std::fmt::Debug for Handshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 不输出 sid。
        f.debug_struct("Handshake").field("ping_interval", &self.ping_interval).finish_non_exhaustive()
    }
}

pub fn parse_open(data: &str) -> PushResult<Handshake> {
    let value: Value = serde_json::from_str(data).map_err(|_| PushError::Protocol)?;
    let sid = value.get("sid").and_then(Value::as_str).ok_or(PushError::Protocol)?;
    if sid.is_empty() || sid.chars().count() > 200 || sid.contains(['&', '?', '#', '/', ' ', '\r', '\n']) {
        return Err(PushError::Protocol);
    }
    let upgrades = value.get("upgrades").and_then(Value::as_array).ok_or(PushError::Protocol)?;
    if !upgrades.iter().any(|u| u.as_str() == Some("websocket")) {
        return Err(PushError::Protocol);
    }
    let ms = |k: &str, default: f64| -> PushResult<f64> {
        let v = match value.get(k) {
            None => default,
            Some(v) => v.as_f64().filter(|_| !v.is_boolean()).ok_or(PushError::Protocol)?,
        };
        if (1000.0..=600_000.0).contains(&v) { Ok(v / 1000.0) } else { Err(PushError::Protocol) }
    };
    Ok(Handshake {
        sid: sid.to_owned(),
        ping_interval: ms("pingInterval", 25_000.0)?,
        ping_timeout: ms("pingTimeout", 60_000.0)?,
    })
}

/// Socket.IO v2 报文：`<type>[<附件数>-][<nsp>,][<ack id>][<json>]`。
#[derive(Clone, Debug, PartialEq)]
pub struct SioPacket {
    pub kind: u8,
    pub nsp: String,
    pub ack_id: Option<u64>,
    pub data: Option<Value>,
}

impl SioPacket {
    pub fn event(&self) -> Option<&str> {
        if !matches!(self.kind, SIO_EVENT | SIO_BINARY_EVENT) {
            return None;
        }
        self.data.as_ref()?.as_array()?.first()?.as_str()
    }

    pub fn args(&self) -> &[Value] {
        match (self.event(), self.data.as_ref().and_then(Value::as_array)) {
            (Some(_), Some(items)) => &items[1..],
            _ => &[],
        }
    }
}

pub fn parse_sio(text: &str) -> PushResult<SioPacket> {
    let k = kind(text.chars().next())?;
    let mut rest = &text[1..];
    if matches!(k, SIO_BINARY_EVENT | SIO_BINARY_ACK) {
        let dash = rest.find('-').ok_or(PushError::Protocol)?;
        if dash == 0 || !rest[..dash].bytes().all(|b| b.is_ascii_digit()) {
            return Err(PushError::Protocol);
        }
        rest = &rest[dash + 1..];
    }
    let mut nsp = "/".to_owned();
    if rest.starts_with('/') {
        match rest.find(',') {
            Some(comma) => {
                nsp = rest[..comma].to_owned();
                rest = &rest[comma + 1..];
            }
            None => {
                nsp = rest.to_owned();
                rest = "";
            }
        }
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let ack_id = if digits > 0 { Some(rest[..digits].parse().map_err(|_| PushError::Protocol)?) } else { None };
    rest = &rest[digits..];
    let data = if rest.is_empty() { None } else { Some(serde_json::from_str(rest).map_err(|_| PushError::Protocol)?) };
    Ok(SioPacket { kind: k, nsp, ack_id, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn polling_payload_text_and_binary_forms() {
        let open = r#"0{"sid":"abc","upgrades":["websocket"]}"#;
        let text = format!("{}:{open}2:40", open.len());
        let p = decode_polling_payload(text.as_bytes()).unwrap_or_default();
        assert_eq!(p.len(), 2);
        assert_eq!(p[1], "40");
        assert_eq!(decode_polling_payload("3:4中文".as_bytes()).unwrap_or_default(), ["4中文"]);
        let binary = [&[0u8, 2, 0xff][..], b"40", &[1, 1, 0xff, 9], &[0, 1, 0xff], b"2"].concat();
        assert_eq!(decode_polling_payload(&binary).unwrap_or_default(), ["40", "2"]);
        assert!(decode_polling_payload(b"5:40").is_err());
        assert!(decode_polling_payload(b"x:40").is_err());
        assert!(decode_polling_payload(&[0, 2, 0xff, b'4']).is_err());
    }

    #[test]
    fn open_packet_is_strict() {
        let h = parse_open(r#"{"sid":"abc","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":5000}"#);
        assert_eq!(h.map(|h| (h.sid, h.ping_interval, h.ping_timeout)), Ok(("abc".into(), 25.0, 5.0)));
        for bad in [
            r#"{"sid":"a/b","upgrades":["websocket"]}"#,
            r#"{"sid":"abc","upgrades":[]}"#,
            r#"{"sid":"abc","upgrades":["websocket"],"pingInterval":10}"#,
            r#"{"sid":"","upgrades":["websocket"]}"#,
            "nope",
        ] {
            assert_eq!(parse_open(bad), Err(PushError::Protocol), "{bad}");
        }
    }

    #[test]
    fn socket_io_packets() {
        let p = parse_sio(r#"2["message",{"topic":"t"}]"#).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((p.event(), p.args()), (Some("message"), &[json!({"topic": "t"})][..]));
        let p = parse_sio("0/admin,").unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((p.kind, p.nsp.as_str()), (0, "/admin"));
        let p = parse_sio(r#"512-/x,7["e"]"#).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((p.nsp.as_str(), p.ack_id, p.event()), ("/x", Some(7), Some("e")));
        assert_eq!(parse_sio("0").map(|p| p.data), Ok(None));
        assert!(parse_sio("9").is_err() && parse_sio("2{bad").is_err() && parse_sio("5-[]").is_err());
        assert_eq!(parse_eio("40"), Ok((4, "0")));
    }
}
