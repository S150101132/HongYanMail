//! 邮件用例：本机加密缓存、文件夹、列表、读信、发信（原 `app/backend.py` 的邮件部分）。
//!
//! 只依赖下层的协议、存储、MIME 与 S/MIME crate；不认识界面和桥接。

pub mod attachments;
pub mod cache;
pub mod certs;
pub mod compose;
pub mod contacts;
pub mod draft;
pub mod folders;
pub mod groups;
pub mod manage;
pub mod outbox;
pub mod read;
pub mod records;
pub mod rules;
pub mod search;
pub mod send;
pub mod sending;
pub mod server;
pub mod smime;
pub mod tags;
pub mod tracking;
pub mod view;

pub use cache::{MailCache, Row};
pub use read::{Document, LocalSource, Mail};
pub use server::MailServer;
