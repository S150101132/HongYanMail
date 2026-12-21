//! 本地存档（只读）：官方 Coremail 客户端的存档包和 Outlook .pst。
//!
//! 目录是一份加密 SQLite（与邮件缓存同样的封装），每封存档邮件一行：信封、附件名、供搜索的纯文本和原文所在位置。
//! 原文从不复制：读一封时回到它的存档包里取，并与目录核对。文件只以只读方式打开。

pub mod catalog;
pub mod pst;
pub mod reader;

pub use catalog::{ArchiveRow, Catalog, PstScan, ScanResult, Search, archive_dir, describe};
pub use pst::PstSource;
