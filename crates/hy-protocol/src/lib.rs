//! Coremail 私有协议：传输（`transport`）和类型化客户端。
//!
//! 只依赖 `hy-core`。上层只看到领域值和固定错误码，看不到 URL、sid、Cookie 或服务器 JSON 的形状。

pub mod client;
pub mod compose;
pub mod delivery;
pub mod directory;
pub mod ext_json;
pub mod http;
pub mod login_page;
pub mod netcheck;
pub mod push;
pub mod settings;
pub mod transport;

pub use client::{Coremail, Mailbox};
pub use transport::{Func, Outcome, Session};
