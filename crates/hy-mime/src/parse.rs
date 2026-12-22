//! MIME → 可显示的邮件文档。在工作线程上解析，不在阅读视图里。

use crate::sanitize::{CidResources, normalize_cid, sanitize_html, sanitize_rich_html};
use crate::text::html_to_text;
use hy_core::consent::EncryptionState;
use hy_core::i18n::pick;
use mailparse::{DispositionType, ParsedMail};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// 与传输层响应上限一致，解密后或明文的大邮件都能完整解析。
pub const MAX_RAW_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_DEPTH: usize = 30;
/// 解析 MIME；结构损坏或嵌套多得离谱时 None。这个 crate 的读取都从这里进。
pub(crate) fn parse(raw: &[u8]) -> Option<ParsedMail<'_>> {
    if hy_core::text::too_many_multiparts(raw) {
        return None;
    }
    mailparse::parse_mail(raw).ok()
}

/// 正文可以内嵌显示的图片类型。
pub const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
/// 有些发件人引用时丢了文件名（reply_..._att4.blob）：这类名字换成内容本身显示的扩展名，图标、预览和打开才都正常。
const GENERIC_EXTENSIONS: [&str; 6] = ["", ".blob", ".bin", ".dat", ".tmp", ".octet-stream"];
/// 没有正文时显示的那句（存档扫描据此当作空正文）。
pub fn no_body() -> &'static str {
    pick("此邮件没有可显示的正文。", "This message has no text to show.")
}

fn unnamed() -> &'static str {
    pick("未命名附件", "Unnamed attachment")
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AttachmentInfo {
    pub part_id: String,
    pub name: String,
    pub media_type: String,
    pub size: Option<usize>,
}

/// 解析结果。`remote_id` 来自服务器，绝不取自 Message-ID。
#[derive(Clone, Debug, Default)]
pub struct MessageDocument {
    pub remote_id: String,
    pub raw_digest: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
    /// 小写头名 → 全部值（已解码）。
    pub headers: BTreeMap<String, Vec<String>>,
    pub cid_resources: CidResources,
    pub encryption_state: EncryptionState,
    pub attachment_payloads: HashMap<String, Vec<u8>>,
}

fn extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && !name[i..].contains('/') => &name[i..],
        _ => "",
    }
}

/// 名字没有有效扩展名时，按内容的魔数补上。
fn true_name(name: &str, media_type: &str, payload: Option<&[u8]>) -> (String, String) {
    let ext = extension(name);
    let Some(head) = payload.filter(|p| !p.is_empty() && GENERIC_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
    else {
        return (name.to_owned(), media_type.to_owned());
    };
    let head = &head[..head.len().min(16)];
    let found = [
        (&b"\x89PNG\r\n\x1a\n"[..], ".png", "image/png"),
        (b"\xff\xd8\xff", ".jpg", "image/jpeg"),
        (b"GIF87a", ".gif", "image/gif"),
        (b"GIF89a", ".gif", "image/gif"),
        (b"%PDF-", ".pdf", "application/pdf"),
    ]
    .iter()
    .find(|(magic, _, _)| head.starts_with(magic))
    .map(|(_, e, t)| (*e, *t))
    .or_else(|| {
        (head.get(..4) == Some(b"RIFF") && head.get(8..12) == Some(b"WEBP")).then_some((".webp", "image/webp"))
    });
    match found {
        Some((e, t)) => (format!("{}{e}", &name[..name.len() - ext.len()]), t.to_owned()),
        None => (name.to_owned(), media_type.to_owned()),
    }
}

/// 附件名去掉路径和控制字符，最长 255 字；空的叫“未命名附件”。
pub fn clean_name(filename: Option<&str>) -> String {
    let base = filename.unwrap_or(unnamed()).replace('\\', "/");
    let base = base.rsplit('/').next().unwrap_or("");
    let name: String = base.chars().filter(|c| !c.is_control()).take(255).collect();
    if name.is_empty() { unnamed().to_owned() } else { name }
}

fn header<'a>(part: &'a ParsedMail<'a>, name: &str) -> Option<String> {
    part.headers.iter().find(|h| h.get_key_ref().eq_ignore_ascii_case(name)).map(|h| h.get_value())
}

fn filename(part: &ParsedMail<'_>) -> Option<String> {
    let d = part.get_content_disposition();
    d.params.get("filename").or_else(|| part.ctype.params.get("name")).cloned().filter(|n| !n.is_empty())
}

/// 目录用的附件名：每个叶子部分里有文件名、标为附件或不是文字的（签名部分除外），按出现顺序；不解码内容。
pub fn leaf_names(raw: &[u8]) -> Vec<String> {
    fn walk(part: &ParsedMail<'_>, depth: usize, out: &mut Vec<String>) {
        let kind = part.ctype.mimetype.to_ascii_lowercase();
        if kind.starts_with("multipart/") && depth < MAX_DEPTH {
            part.subparts.iter().for_each(|p| walk(p, depth + 1, out));
        } else if !["application/pkcs7-signature", "application/x-pkcs7-signature"].contains(&kind.as_str()) {
            let name = filename(part);
            if name.is_some() || is_attachment(part) || !kind.starts_with("text/") {
                out.push(name.unwrap_or_default());
            }
        }
    }
    let mut out = Vec::new();
    if let Some(top) = parse(raw) {
        walk(&top, 0, &mut out);
    }
    out
}

fn is_attachment(part: &ParsedMail<'_>) -> bool {
    part.get_content_disposition().disposition == DispositionType::Attachment
}

/// 与原系统一致：标为附件、有文件名、或是转发的整封邮件（message/rfc822）都算附件。
fn attached(part: &ParsedMail<'_>) -> bool {
    is_attachment(part) || filename(part).is_some() || part.ctype.mimetype == "message/rfc822"
}

/// 正文按声明的字符集解码；没有声明时按 UTF-8，认不出的字符集也按 UTF-8（坏字节替换为 �）。
fn decode_text(part: &ParsedMail<'_>, payload: &[u8]) -> String {
    let declared = part.ctype.params.get("charset").map(|c| c.trim().to_owned()).filter(|c| !c.is_empty());
    match declared.and_then(|c| charset::Charset::for_label(c.as_bytes())) {
        Some(cs) => cs.decode(payload).0.into_owned(),
        None => String::from_utf8_lossy(payload).into_owned(),
    }
}

/// 没有字符集标注的正文（服务器按部分取正文时会丢掉 charset）：先试 UTF-8，再用 HTML 里写的字符集，
/// 都没有就按 GB18030（中文邮件最常见的）。
pub fn decode_unlabeled(data: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(data) {
        return text.to_owned();
    }
    let head = &data[..data.len().min(4096)];
    static CHARSET: std::sync::LazyLock<Option<regex::bytes::Regex>> =
        std::sync::LazyLock::new(|| regex::bytes::Regex::new(r#"(?i)charset\s*=\s*["']?([A-Za-z0-9_-]{2,20})"#).ok());
    let named = CHARSET
        .as_ref()
        .and_then(|re| re.captures(head))
        .and_then(|c| c.get(1))
        .and_then(|m| charset::Charset::for_label(m.as_bytes()));
    let fallback = charset::Charset::for_label(b"gb18030");
    match named.or(fallback) {
        Some(cs) => cs.decode(data).0.into_owned(),
        None => String::from_utf8_lossy(data).into_owned(),
    }
}

struct Walk<'m> {
    attachments: Vec<AttachmentInfo>,
    resources: CidResources,
    attachment_payloads: HashMap<String, Vec<u8>>,
    /// 附件 part id → Content-ID（正文可能内嵌显示的图片）。
    inline_cids: HashMap<String, String>,
    bodies: HashMap<*const ParsedMail<'m>, Vec<u8>>,
    total: usize,
}

enum Stop {
    TooDeep,
    TooLarge,
}

impl<'m> Walk<'m> {
    fn visit(&mut self, part: &'m ParsedMail<'m>, part_id: &str, depth: usize, hidden: bool) -> Result<(), Stop> {
        if depth > MAX_DEPTH {
            return Err(Stop::TooDeep);
        }
        let attached = attached(part);
        let multipart = part.ctype.mimetype.starts_with("multipart/");
        let payload = if multipart { None } else { part.get_body_raw().ok() };
        if let Some(p) = &payload {
            self.total += p.len();
            if self.total > MAX_DECODED_BYTES {
                return Err(Stop::TooLarge);
            }
            // 只有正文候选才留一份，附件和图片不复制。
            if !attached && !hidden && matches!(part.ctype.mimetype.as_str(), "text/plain" | "text/html") {
                self.bodies.insert(part as *const _, p.clone());
            }
        }
        let cid = header(part, "Content-ID").map(|c| normalize_cid(&c)).filter(|c| !c.is_empty());
        let image = IMAGE_TYPES.contains(&part.ctype.mimetype.as_str());
        if attached && !hidden {
            let (name, media_type) =
                true_name(&clean_name(filename(part).as_deref()), &part.ctype.mimetype, payload.as_deref());
            self.attachments.push(AttachmentInfo {
                part_id: part_id.to_owned(),
                name,
                media_type,
                size: payload.as_ref().map(Vec::len),
            });
            if let Some(p) = &payload {
                self.attachment_payloads.insert(part_id.to_owned(), p.clone());
            }
            if let Some(c) = &cid
                && image
                && !is_attachment(part)
            {
                self.inline_cids.insert(part_id.to_owned(), c.clone());
            }
        }
        if !hidden
            && !is_attachment(part)
            && image
            && let (Some(p), Some(c)) = (&payload, &cid)
        {
            self.resources.entry(c.clone()).or_insert_with(|| (part.ctype.mimetype.clone(), p.clone()));
        }
        for (index, child) in part.subparts.iter().enumerate() {
            self.visit(child, &format!("{part_id}.{}", index + 1), depth + 1, hidden || attached)?;
        }
        Ok(())
    }

    /// 正文：mixed 取第一个子部分为正文根；alternative 取最后一个有内容的纯文本和 HTML。
    fn body(&self, part: &'m ParsedMail<'m>, rich: bool) -> (String, Option<String>) {
        if attached(part) {
            return (String::new(), None);
        }
        if part.ctype.mimetype.starts_with("multipart/") {
            if part.ctype.mimetype != "multipart/alternative" {
                return part.subparts.first().map_or((String::new(), None), |c| self.body(c, rich));
            }
            let (mut text, mut html) = (String::new(), None);
            for child in &part.subparts {
                let (t, h) = self.body(child, rich);
                if !t.is_empty() {
                    text = t;
                }
                if h.as_deref().is_some_and(|h| !h.is_empty()) {
                    html = h;
                }
            }
            return (text, html);
        }
        let payload = self.bodies.get(&(part as *const _)).map_or(&[][..], Vec::as_slice);
        match part.ctype.mimetype.as_str() {
            "text/plain" => (decode_text(part, payload), None),
            "text/html" => {
                let decoded = decode_text(part, payload);
                let clean = if rich {
                    sanitize_rich_html(&decoded, &self.resources, false)
                } else {
                    sanitize_html(&decoded, &self.resources)
                };
                (String::new(), Some(clean))
            }
            _ => (String::new(), None),
        }
    }
}

/// 解析一封邮件。`rich`：正文用富文本清洗。
pub fn parse_mime(raw: &[u8], remote_id: &str, rich: bool) -> MessageDocument {
    let mut doc = MessageDocument {
        remote_id: remote_id.to_owned(),
        raw_digest: Sha256::digest(raw).iter().map(|b| format!("{b:02x}")).collect(),
        ..MessageDocument::default()
    };
    let note = |doc: &mut MessageDocument, text: &str| doc.text = text.to_owned();
    if raw.len() > MAX_RAW_BYTES {
        note(
            &mut doc,
            pick(
                "邮件原始内容超出大小限制，未加载正文。",
                "The message is over the size limit, so its text was not loaded.",
            ),
        );
        return doc;
    }
    let Some(message) = parse(raw) else {
        note(
            &mut doc,
            pick(
                "邮件格式损坏或层级超出限制，未加载正文。",
                "The message is damaged or nested too deeply, so its text was not loaded.",
            ),
        );
        return doc;
    };
    for h in &message.headers {
        doc.headers.entry(h.get_key_ref().to_lowercase()).or_default().push(h.get_value());
    }
    let mimetype = message.ctype.mimetype.as_str();
    if matches!(mimetype, "application/pkcs7-mime" | "application/x-pkcs7-mime" | "multipart/encrypted") {
        let enveloped = mimetype != "multipart/encrypted"
            && message.ctype.params.get("smime-type").is_some_and(|t| t.eq_ignore_ascii_case("enveloped-data"));
        if enveloped {
            note(
                &mut doc,
                pick(
                    "加密邮件已锁定，请解锁证书后解密。",
                    "This encrypted message is locked. Unlock your certificate to decrypt it.",
                ),
            );
            doc.encryption_state = EncryptionState::Locked;
        } else {
            note(
                &mut doc,
                pick(
                    "加密或签名封装格式尚不支持，未加载正文。",
                    "This encryption or signature format isn't supported, so the text was not loaded.",
                ),
            );
            doc.encryption_state = EncryptionState::Unsupported;
        }
        return doc;
    }
    let mut walk = Walk {
        attachments: Vec::new(),
        resources: CidResources::new(),
        attachment_payloads: HashMap::new(),
        inline_cids: HashMap::new(),
        bodies: HashMap::new(),
        total: 0,
    };
    match walk.visit(&message, "1", 0, false) {
        Err(Stop::TooDeep) => {
            note(
                &mut doc,
                pick(
                    "邮件 MIME 层级超出限制，未加载正文。",
                    "The message is nested too deeply, so its text was not loaded.",
                ),
            );
            return doc;
        }
        Err(Stop::TooLarge) => {
            note(
                &mut doc,
                pick(
                    "邮件解码内容超出大小限制，未加载正文。",
                    "The decoded message is over the size limit, so its text was not loaded.",
                ),
            );
            return doc;
        }
        Ok(()) => {}
    }
    let (text, html) = walk.body(&message, rich);
    let html = html.filter(|h| !h.is_empty());
    let mut attachments = walk.attachments;
    if let Some(h) = &html
        && !walk.inline_cids.is_empty()
    {
        // 签名 logo 和粘贴的图片（Outlook 的 image001.png…）被正文用 cid: 显示时算正文的一部分，
        // 不是用户附上的文件；正文没引用的图片仍列为附件，可以保存。
        static CID_REF: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"cid:([^"'\s>)]+)"#).unwrap_or_else(|e| panic!("{e}")));
        let shown: Vec<String> = CID_REF.captures_iter(h).map(|c| normalize_cid(&c[1])).collect();
        attachments.retain(|a| walk.inline_cids.get(&a.part_id).is_none_or(|c| !shown.contains(c)));
    }
    doc.text = if !text.is_empty() {
        text
    } else if let Some(h) = &html {
        html_to_text(h)
    } else {
        no_body().to_owned()
    };
    doc.html = html;
    doc.attachments = attachments;
    doc.cid_resources = walk.resources;
    doc.attachment_payloads = walk.attachment_payloads;
    doc
}
