//! 发信附件的唯一限制规则（服务器上传与本机草稿共用）。

use crate::error::{AppError, ErrorCode};

pub const MAX_FILE_SIZE: usize = 10 * 1024 * 1024;
pub const MAX_TOTAL_SIZE: usize = 20 * 1024 * 1024;
pub const MAX_ATTACHMENTS: usize = 20;

/// 写信时的一个附件（只在内存里，不记录本机路径）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DraftAttachment {
    pub name: String,
    pub media_type: String,
    #[serde(with = "crate::attachment::base64_bytes")]
    pub payload: Vec<u8>,
}

fn media_type_ok(t: &str) -> bool {
    let token = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "!#$&^_.+-".contains(c));
    t.split_once('/').is_some_and(|(a, b)| token(a) && token(b))
}

fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.chars().count() <= 255
        && !n.contains(['\r', '\n', '\0', '/', '\\', '"'])
        && n != "."
        && n != ".."
}

/// 数量、单个大小、总大小、文件名和类型。
pub fn validate(attachments: &[DraftAttachment]) -> Result<(), AppError> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(ErrorCode::AttachmentTooLarge.into());
    }
    let mut total = 0;
    for a in attachments {
        if !name_ok(&a.name) || !media_type_ok(&a.media_type) {
            return Err(ErrorCode::InvalidAttachment.into());
        }
        if a.payload.len() > MAX_FILE_SIZE {
            return Err(ErrorCode::AttachmentTooLarge.into());
        }
        total += a.payload.len();
    }
    if total > MAX_TOTAL_SIZE { Err(ErrorCode::AttachmentTooLarge.into()) } else { Ok(()) }
}

/// 附件内容在 JSON 中以 base64 保存（全仓库唯一的 base64 实现是 `base64` crate 的标准字母表）。
pub mod base64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn encode(data: &[u8]) -> String {
        STANDARD.encode(data)
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        STANDARD.decode(compact).ok()
    }

    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(data))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        decode(&text).ok_or_else(|| serde::de::Error::custom("invalid base64"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, size: usize) -> DraftAttachment {
        DraftAttachment { name: name.into(), media_type: "application/pdf".into(), payload: vec![0; size] }
    }

    #[test]
    fn limits() {
        assert!(validate(&[a("报告.pdf", 10)]).is_ok());
        assert_eq!(validate(&[a("a/b.pdf", 1)]).map_err(|e| e.code), Err(ErrorCode::InvalidAttachment));
        assert_eq!(validate(&[a("x", MAX_FILE_SIZE + 1)]).map_err(|e| e.code), Err(ErrorCode::AttachmentTooLarge));
        let many: Vec<_> = (0..3).map(|i| a(&format!("{i}"), 9 * 1024 * 1024)).collect();
        assert_eq!(validate(&many).map_err(|e| e.code), Err(ErrorCode::AttachmentTooLarge));
        let mut bad = a("x", 1);
        bad.media_type = "pdf".into();
        assert_eq!(validate(&[bad]).map_err(|e| e.code), Err(ErrorCode::InvalidAttachment));
    }

    #[test]
    fn base64_round_trip() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"\xff\x00\x10hello"] {
            let enc = base64_bytes::encode(data);
            assert_eq!(base64_bytes::decode(&enc).as_deref(), Some(data));
        }
        assert_eq!(base64_bytes::encode(b"foobar"), "Zm9vYmFy");
    }
}
