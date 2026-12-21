//! 鸿雁的领域词表与纯规则。这里没有 I/O：不联网、不读写文件、不依赖界面框架。
//!
//! 每个模块是它那条业务规则的唯一权威实现；其他 crate 只能调用，不能复制。

pub mod address;
pub mod attachment;
pub mod consent;
pub mod conversation;
pub mod diagnostics;
pub mod error;
pub mod i18n;
pub mod id;
pub mod mail_time;
pub mod model;
pub mod names;
pub mod project;
pub mod search;
pub mod stored;
pub mod text;

pub use error::{AppError, AppResult, ErrorCode};
