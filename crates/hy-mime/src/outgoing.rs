//! 发出邮件的 MIME 写出：正文实体（纯文本或 HTML + 内嵌图片 + 附件）、外层头部、编码与折行。
//!
//! 只负责字节形状，不加密不签名（S/MIME 组装在 hy-mail）。写出的形状与原系统一致：
//! HTML 正文是 multipart/alternative（纯文本 + multipart/related(HTML + 图片)），附件在 multipart/mixed 里，
//! 转发的 .eml 作为 message/rfc822 原样附上。行尾一律 CRLF。

use crate::text::html_to_text;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hy_core::attachment::DraftAttachment;
use hy_core::{AppError, ErrorCode};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// 正文里可以变成内嵌部件的图片类型 → 扩展名。
pub const INLINE_TYPES: [(&str, &str); 5] =
    [("image/png", "png"), ("image/jpeg", "jpg"), ("image/gif", "gif"), ("image/webp", "webp"), ("image/bmp", "bmp")];

static DATA_IMG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(<img\b[^>]*?\bsrc\s*=\s*)(["'])data:([A-Za-z/+.-]+);base64,([^"']*)["']"#)
        .unwrap_or_else(|e| panic!("{e}"))
});
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(["'])hy-inline:(\d+)(["'])"#).unwrap_or_else(|e| panic!("{e}")));

/// 写信编辑器把插入的图片作为 data: 地址留在 HTML 里；发送时每张变成独立部件。
/// 返回（图片位置换成 `hy-inline:N` 的 HTML，图片列表）。同一张图贴两次只算一个部件；其他 data: 地址删掉。
pub fn extract_inline(html: &str) -> Result<(String, Vec<DraftAttachment>), AppError> {
    let mut images: Vec<DraftAttachment> = Vec::new();
    let mut seen: Vec<[u8; 32]> = Vec::new();
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    for c in DATA_IMG.captures_iter(html) {
        let (Some(all), Some(prefix), Some(quote), Some(kind), Some(data)) =
            (c.get(0), c.get(1), c.get(2), c.get(3), c.get(4))
        else {
            continue;
        };
        // 引号要成对：结尾引号与开头不同时不当作 src。
        if !all.as_str().ends_with(quote.as_str()) {
            continue;
        }
        out.push_str(&html[last..all.start()]);
        last = all.end();
        let mut kind = kind.as_str().to_ascii_lowercase();
        if kind == "image/jpg" {
            kind = "image/jpeg".into();
        }
        let q = quote.as_str();
        let Some((_, ext)) = INLINE_TYPES.iter().find(|(t, _)| *t == kind) else {
            out.push_str(&format!("{}{q}{q}", prefix.as_str()));
            continue;
        };
        let compact: String = data.as_str().chars().filter(|c| !c.is_whitespace()).collect();
        let payload = STANDARD.decode(compact).map_err(|_| AppError::new(ErrorCode::InvalidAttachment))?;
        if payload.is_empty() {
            return Err(ErrorCode::InvalidAttachment.into());
        }
        let key: [u8; 32] = Sha256::digest(&payload).into();
        let index = match seen.iter().position(|k| *k == key) {
            Some(i) => i,
            None => {
                seen.push(key);
                images.push(DraftAttachment {
                    name: format!("image{}.{ext}", images.len() + 1),
                    media_type: kind,
                    payload,
                });
                images.len() - 1
            }
        };
        out.push_str(&format!("{}{q}hy-inline:{index}{q}", prefix.as_str()));
    }
    out.push_str(&html[last..]);
    Ok((out, images))
}

/// 把 `extract_inline` 留下的记号换成真正的地址（cid:… 或服务器的图片地址）。
pub fn fill_inline(template: &str, sources: &[String]) -> String {
    TOKEN
        .replace_all(template, |c: &regex::Captures<'_>| {
            let src = c.get(2).and_then(|n| n.as_str().parse::<usize>().ok()).and_then(|i| sources.get(i));
            match (c.get(1), src, c.get(3)) {
                (Some(a), Some(src), Some(b)) if a.as_str() == b.as_str() => {
                    format!("{}{src}{}", a.as_str(), b.as_str())
                }
                _ => c.get(0).map(|m| m.as_str().to_owned()).unwrap_or_default(),
            }
        })
        .into_owned()
}

pub fn has_inline(html: &str) -> bool {
    DATA_IMG.is_match(html)
}

// ---------------------------------------------------------------- 编码

/// 头部值：纯 ASCII 原样，否则 RFC 2047 B 编码（UTF-8），每个编码字不超过 75 字符，用 CRLF+空格 连接。
pub fn encode_word(value: &str) -> String {
    // 换行绝不进头部（防止注入新头部）；其他控制字符走编码。
    let value = value.replace(['\r', '\n'], " ");
    let value = value.as_str();
    if printable(value) && !value.contains("=?") {
        return value.to_owned();
    }
    let mut words = Vec::new();
    let mut chunk = String::new();
    for ch in value.chars() {
        // 45 字节原文 → 60 字符 base64，加上 =?utf-8?B??= 共 72。
        if chunk.len() + ch.len_utf8() > 45 {
            words.push(format!("=?utf-8?B?{}?=", STANDARD.encode(&chunk)));
            chunk.clear();
        }
        chunk.push(ch);
    }
    if !chunk.is_empty() {
        words.push(format!("=?utf-8?B?{}?=", STANDARD.encode(&chunk)));
    }
    words.join("\r\n ")
}

/// 一个地址：有名字时 `名字 <地址>`（名字按需编码，ASCII 名字加引号）。
pub fn format_address(name: &str, address: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\\')).collect();
    let name = name.trim();
    if name.is_empty() {
        address.to_owned()
    } else if printable(name) {
        format!("\"{name}\" <{address}>")
    } else {
        format!("{} <{address}>", encode_word(name))
    }
}

/// 参数值：ASCII 用引号，否则 RFC 2231 `name*=utf-8''…`。
/// 可见 ASCII 和空格。
fn printable(value: &str) -> bool {
    value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn param(name: &str, value: &str) -> String {
    if printable(value) && !value.contains(['"', '\\']) {
        return format!("{name}=\"{value}\"");
    }
    let encoded: String = value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("{name}*=utf-8''{encoded}")
}

/// base64，76 字符一行。
pub fn base64_lines(data: &[u8]) -> Vec<u8> {
    let text = STANDARD.encode(data);
    let mut out = Vec::with_capacity(text.len() + text.len() / 76 * 2 + 2);
    for line in text.as_bytes().chunks(76) {
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// 把文本的行尾统一成 CRLF。
fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

// ---------------------------------------------------------------- 实体

/// 一个 MIME 部件：头部 + 已编码的正文，或若干子部件。
#[derive(Clone, Debug)]
pub struct Part {
    pub headers: Vec<(String, String)>,
    body: Body,
}

#[derive(Clone, Debug)]
enum Body {
    Leaf(Vec<u8>),
    Multi(Vec<Part>),
}

fn boundary(seed: &[u8]) -> String {
    let digest = Sha256::digest(seed);
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("----=_hongyan_{hex}")
}

impl Part {
    /// 文本部件。`base64`：签名内容必须防中转改写，强制 base64；否则纯 ASCII 短行用 7bit，其余 base64。
    pub fn text(text: &str, subtype: &str, base64: bool) -> Self {
        let body = crlf(text);
        let plain = !base64 && body.is_ascii() && body.split("\r\n").all(|l| l.len() <= 76);
        let (cte, bytes) = if plain { ("7bit", body.into_bytes()) } else { ("base64", base64_lines(body.as_bytes())) };
        Self {
            headers: vec![
                ("Content-Type".into(), format!("text/{subtype}; charset=\"utf-8\"")),
                ("Content-Transfer-Encoding".into(), cte.into()),
            ],
            body: Body::Leaf(bytes),
        }
    }

    /// 二进制部件（附件、内嵌图片），base64。
    pub fn binary(media_type: &str, data: &[u8], disposition: &str, filename: &str) -> Self {
        Self {
            headers: vec![
                ("Content-Type".into(), media_type.to_owned()),
                ("Content-Transfer-Encoding".into(), "base64".into()),
                ("Content-Disposition".into(), format!("{disposition}; {}", param("filename", filename))),
            ],
            body: Body::Leaf(base64_lines(data)),
        }
    }

    /// 转发的邮件：message/rfc822，原样附上（不再编码）。
    pub fn message(raw: &[u8], filename: &str) -> Self {
        let mut body = raw.to_vec();
        if !body.ends_with(b"\r\n") {
            body.extend_from_slice(b"\r\n");
        }
        Self {
            headers: vec![
                ("Content-Type".into(), "message/rfc822".into()),
                ("Content-Disposition".into(), format!("attachment; {}", param("filename", filename))),
            ],
            body: Body::Leaf(body),
        }
    }

    /// multipart/<subtype>。分隔符由内容摘要生成，再确认不出现在内容里。
    pub fn multi(subtype: &str, parts: Vec<Part>) -> Self {
        Self { headers: vec![("Content-Type".into(), subtype.to_owned())], body: Body::Multi(parts) }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// 写出（CRLF）：头部、空行、正文。
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut Vec<u8>) {
        match &self.body {
            Body::Leaf(bytes) => {
                write_headers(out, &self.headers);
                out.extend_from_slice(b"\r\n");
                out.extend_from_slice(bytes);
            }
            Body::Multi(parts) => {
                let children: Vec<Vec<u8>> = parts.iter().map(Part::to_bytes).collect();
                let mut seed: Vec<u8> = children.concat();
                let mut mark = boundary(&seed);
                while children.iter().any(|c| c.windows(mark.len()).any(|w| w == mark.as_bytes())) {
                    seed.push(0);
                    mark = boundary(&seed);
                }
                let mut headers = self.headers.clone();
                if let Some(h) = headers.iter_mut().find(|(n, _)| n == "Content-Type") {
                    h.1 = format!("multipart/{}; boundary=\"{mark}\"", h.1);
                }
                write_headers(out, &headers);
                out.extend_from_slice(b"\r\n");
                for child in &children {
                    out.extend_from_slice(format!("--{mark}\r\n").as_bytes());
                    out.extend_from_slice(child);
                    if !child.ends_with(b"\r\n") {
                        out.extend_from_slice(b"\r\n");
                    }
                }
                out.extend_from_slice(format!("--{mark}--\r\n").as_bytes());
            }
        }
    }
}

/// 写头部；超过 78 字符的在空白处折行（编码字之间本身已带 CRLF+空格）。
pub fn write_headers(out: &mut Vec<u8>, headers: &[(String, String)]) {
    for (name, value) in headers {
        // 只保留本模块写出的折行（CRLF 后跟空格）；其他裸 CR/LF 一律换成空格，不能开出新头部。
        let value: Vec<String> = value.split("\r\n ").map(|seg| seg.replace(['\r', '\n'], " ")).collect();
        let value = value.join("\r\n ");
        let name: String = name.chars().filter(|c| c.is_ascii_graphic() && *c != ':').collect();
        let line = format!("{name}: {value}");
        let mut written = 0;
        for (i, piece) in line.split("\r\n").enumerate() {
            if i > 0 {
                out.extend_from_slice(b"\r\n");
                written = 0;
            }
            for (j, word) in piece.split(' ').enumerate() {
                if j > 0 {
                    if written + 1 + word.len() > 78 && written > 0 && !(i == 0 && j == 1) {
                        out.extend_from_slice(b"\r\n ");
                        written = 1;
                    } else {
                        out.push(b' ');
                        written += 1;
                    }
                }
                out.extend_from_slice(word.as_bytes());
                written += word.len();
            }
        }
        out.extend_from_slice(b"\r\n");
    }
}

/// 写信内容：正文与附件。
#[derive(Debug)]
pub struct Content<'a> {
    pub body: &'a str,
    pub is_html: bool,
    pub attachments: &'a [DraftAttachment],
}

/// 正文实体（不含 MIME-Version 和邮件头）：加密时整体放进信封，签名时逐字节签名。
/// `cid`：给第 N 张内嵌图片生成 Content-ID（不带尖括号）。
pub fn inner_entity(
    content: &Content<'_>,
    force_base64: bool,
    cid: &mut dyn FnMut(usize) -> String,
) -> Result<Vec<u8>, AppError> {
    let body = if content.is_html {
        let (template, images) = extract_inline(content.body)?;
        let cids: Vec<String> = (0..images.len()).map(&mut *cid).collect();
        let html = fill_inline(&template, &cids.iter().map(|c| format!("cid:{c}")).collect::<Vec<_>>());
        let text = html_to_text(&template);
        let text = if text.trim().is_empty() { " ".to_owned() } else { text };
        let html_part = Part::text(&html, "html", force_base64);
        let html_part = if images.is_empty() {
            html_part
        } else {
            let mut related = vec![html_part];
            for (image, id) in images.iter().zip(&cids) {
                related.push(
                    Part::binary(&image.media_type, &image.payload, "inline", &image.name)
                        .with_header("Content-ID", &format!("<{id}>")),
                );
            }
            Part::multi("related", related)
        };
        Part::multi("alternative", vec![Part::text(&text, "plain", force_base64), html_part])
    } else {
        Part::text(content.body, "plain", force_base64)
    };
    if content.attachments.is_empty() {
        return Ok(body.to_bytes());
    }
    let mut mixed = vec![body];
    for a in content.attachments {
        mixed.push(if a.media_type.eq_ignore_ascii_case("message/rfc822") {
            Part::message(&a.payload, &a.name)
        } else {
            Part::binary(&a.media_type, &a.payload, "attachment", &a.name)
        });
    }
    Ok(Part::multi("mixed", mixed).to_bytes())
}

/// 发出邮件的外层头部。
#[derive(Debug)]
pub struct Envelope<'a> {
    pub from: &'a str,
    pub display_name: &'a str,
    pub to: &'a [String],
    pub cc: &'a [String],
    pub subject: &'a str,
    /// RFC 2822 日期文字（调用方按本地时区生成）。
    pub date: &'a str,
    pub message_id: &'a str,
    pub in_reply_to: &'a str,
    pub references: &'a str,
    pub request_receipt: bool,
}

/// 密送人从不写进任何头部。
pub fn outer_headers(e: &Envelope<'_>) -> Vec<(String, String)> {
    let mut h = vec![("From".to_owned(), format_address(e.display_name, e.from))];
    if !e.to.is_empty() {
        h.push(("To".into(), e.to.join(", ")));
    }
    if !e.cc.is_empty() {
        h.push(("Cc".into(), e.cc.join(", ")));
    }
    h.push(("Subject".into(), encode_word(e.subject)));
    h.push(("Date".into(), e.date.to_owned()));
    h.push(("Message-ID".into(), e.message_id.to_owned()));
    for (name, value) in [("In-Reply-To", e.in_reply_to), ("References", e.references)] {
        if !value.is_empty() && !value.contains(['\r', '\n']) {
            h.push((name.into(), value.to_owned()));
        }
    }
    if e.request_receipt {
        h.push(("Disposition-Notification-To".into(), e.from.to_owned())); // 服务器对 requestReadReceipt 也这样加。
    }
    h
}
