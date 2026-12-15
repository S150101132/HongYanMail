//! Coremail 实时推送：Socket.IO v2 / Engine.IO v3，走 WebSocket（原 `protocol/push.py`）。
//!
//! 形状取自官方客户端日志和二进制字符串（analysis/push-shape-*.json）：
//! - 在邮件服务器来源上 `GET /socket.io/1/?t=<ms>&EIO=3&transport=polling` 握手，靠 `Coremail.sid` Cookie 认证；
//! - 升级到 `wss://<host>/socket.io/1/websocket/?EIO=3&transport=websocket&sid=<eio sid>`，交换 `2probe`/`3probe`/`5`；
//! - 新邮件、修改、删除时服务器推 Socket.IO 事件（`42[...]`）；客户端每 `pingInterval` 发 `2`。
//!
//! 只与邮件服务器同源通信；推送断开时由上层的定时收信兜底。
//! RFC 6455 帧编解码用 `tungstenite`（原系统因只用标准库而自写了 250 行）。

mod channel;
mod config;
mod packets;
mod socket;
mod worker;

pub use channel::{Clock, Connect, Socket, monotonic};
pub use config::{Credentials, PushConfig};
pub use packets::{Handshake, PushError, SioPacket};
pub use socket::TlsConnect;
pub use worker::{Backoff, Environment, PushClient, PushState};
