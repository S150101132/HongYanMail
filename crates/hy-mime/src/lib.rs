//! 邮件内容：MIME 解析（`parse`）、HTML 两级清洗（`sanitize`）、HTML 转纯文本（`text`）、会议邀请（`icalendar`）。
//!
//! 原系统 `mime/parser.py`、`mime/sanitizer.py` 的移植。解析器换成 `mailparse`，
//! 清洗换成 `ammonia`（与原系统的 bleach 同样基于 HTML5 解析器的白名单清洗）。

pub mod icalendar;
pub mod outgoing;
pub mod parse;
pub mod sanitize;
pub mod text;

pub use parse::{
    AttachmentInfo, IMAGE_TYPES, MessageDocument, clean_name, decode_unlabeled, leaf_names, no_body, parse_mime,
};
pub use sanitize::{CidResources, normalize_cid, sanitize_html, sanitize_rich_html};
pub use text::html_to_text;
