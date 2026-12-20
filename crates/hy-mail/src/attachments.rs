//! 附件：取字节、能不能直接打开、应用内预览。
//!
//! 图片和 PDF 按字节识别，绝不只看文件名；SVG 只在清洗后以 `<img>` 显示；
//! HTML 与 Office 文档转成清洗过的 HTML，放在与正文相同的无脚本、无网络框里。

use crate::read::Mail;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hy_core::consent::EncryptionState;
use hy_core::error::{AppResult, ErrorCode};
use hy_preview::Sheet;
use serde::Serialize;
use std::collections::HashMap;

pub const PREVIEW_IMAGE_LIMIT: usize = 20 * 1024 * 1024;
pub const PREVIEW_PDF_LIMIT: usize = 50 * 1024 * 1024;
pub const PREVIEW_TEXT_LIMIT: usize = 2 * 1024 * 1024;
pub const PREVIEW_HTML_LIMIT: usize = 5 * 1024 * 1024;
pub const PREVIEW_OFFICE_LIMIT: usize = 30 * 1024 * 1024;
/// 会议邀请的日历部分在附件列表里的名字。
pub const INVITE_PART: &str = "invite.ics";

const PREVIEW_TEXT: &[&str] = &[
    ".txt",
    ".log",
    ".csv",
    ".tsv",
    ".md",
    ".markdown",
    ".json",
    ".xml",
    ".ini",
    ".cfg",
    ".conf",
    ".yaml",
    ".yml",
    ".eml",
    ".toml",
    ".properties",
    ".rst",
    ".tex",
    ".srt",
    ".vtt",
    ".ics",
    ".vcf",
    ".diff",
    ".patch",
    ".sql",
    ".py",
    ".pyw",
    ".js",
    ".mjs",
    ".ts",
    ".tsx",
    ".jsx",
    ".vue",
    ".java",
    ".kt",
    ".kts",
    ".gradle",
    ".groovy",
    ".scala",
    ".c",
    ".h",
    ".cc",
    ".cpp",
    ".cxx",
    ".hpp",
    ".cs",
    ".go",
    ".rs",
    ".rb",
    ".php",
    ".pl",
    ".lua",
    ".r",
    ".swift",
    ".m",
    ".dart",
    ".sh",
    ".bash",
    ".bat",
    ".cmd",
    ".ps1",
    ".psm1",
    ".css",
    ".scss",
    ".sass",
    ".less",
    ".proto",
    ".graphql",
    ".dockerfile",
    ".env",
    ".gitignore",
    ".editorconfig",
    ".reg",
    ".nfo",
    ".asc",
    ".pem",
    ".crt",
];
const PREVIEW_HTML: &[&str] = &[".html", ".htm", ".xhtml"];
const PREVIEW_OFFICE: &[(&str, Office)] = &[
    (".docx", Office::Docx),
    (".docm", Office::Docx),
    (".dotx", Office::Docx),
    (".dotm", Office::Docx),
    (".xlsx", Office::Xlsx),
    (".xlsm", Office::Xlsx),
    (".xltx", Office::Xlsx),
    (".xltm", Office::Xlsx),
    (".pptx", Office::Pptx),
    (".pptm", Office::Pptx),
    (".ppsx", Office::Pptx),
    (".ppsm", Office::Pptx),
    (".potx", Office::Pptx),
];
/// “打开”绝不直接启动邮件里的程序或脚本；它们仍可保存。
pub const BLOCKED_OPEN: &[&str] = &[
    ".exe",
    ".com",
    ".scr",
    ".pif",
    ".bat",
    ".cmd",
    ".msi",
    ".msp",
    ".mst",
    ".cpl",
    ".msc",
    ".jar",
    ".lnk",
    ".url",
    ".website",
    ".appref-ms",
    ".application",
    ".gadget",
    ".hta",
    ".js",
    ".jse",
    ".vb",
    ".vbs",
    ".vbe",
    ".wsf",
    ".wsh",
    ".wsc",
    ".ws",
    ".ps1",
    ".ps1xml",
    ".ps2",
    ".psc1",
    ".psm1",
    ".reg",
    ".inf",
    ".scf",
    ".sct",
    ".shb",
    ".shs",
    ".chm",
    ".hlp",
    ".vsto",
    ".xll",
    ".dll",
    ".sys",
    ".drv",
    ".ocx",
    ".library-ms",
    ".settingcontent-ms",
];

/// 宿主提供的图片转换（TIFF → PNG），失败返回 None。
pub type ConvertImage = dyn Fn(&[u8]) -> Option<Vec<u8>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Office {
    Docx,
    Xlsx,
    Pptx,
}

/// 预览方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Image(&'static str),
    Pdf,
    Html,
    Office(Office),
    Text,
}

/// 取出的附件。
#[derive(Clone, Debug)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    pub data: Vec<u8>,
}

/// 附件预览，字段与界面契约一致（`kind` 区分）。
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Preview {
    Pdf {
        name: String,
        size: usize,
    },
    Image {
        name: String,
        size: usize,
        data: String,
    },
    Text {
        name: String,
        size: usize,
        text: String,
        truncated: bool,
    },
    Html {
        name: String,
        size: usize,
        doc: &'static str,
        html: String,
        #[serde(rename = "hasRemoteImages", skip_serializing_if = "Option::is_none")]
        has_remote_images: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        truncated: Option<bool>,
    },
    Sheet {
        name: String,
        size: usize,
        sheets: Vec<Sheet>,
    },
}

fn ends_with_any(lower: &str, list: &[&str]) -> bool {
    list.iter().any(|e| lower.ends_with(e))
}

/// 邮件里附带的邮件（message/rfc822 或 .eml）。
pub fn is_attached_mail(name: &str, media_type: &str) -> bool {
    media_type.eq_ignore_ascii_case("message/rfc822") || name.to_lowercase().ends_with(".eml")
}

/// 程序或脚本：不能从邮件直接打开。文件名末尾的点和空格在 Windows 上会被忽略，所以先去掉。
pub fn is_blocked_open(name: &str) -> bool {
    ends_with_any(name.to_lowercase().trim_end_matches(['.', ' ']), BLOCKED_OPEN)
}

/// 按字节（图片、PDF、Office 包）再按文件名判断预览方式。
pub fn preview_kind(name: &str, data: &[u8]) -> Option<PreviewKind> {
    let lower = name.to_lowercase();
    let head = &data[..data.len().min(16)];
    let at = |r: std::ops::Range<usize>| head.get(r).unwrap_or(&[]);
    let image = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if at(0..4) == b"RIFF" && at(8..12) == b"WEBP" {
        Some("image/webp")
    } else if at(0..2) == b"BM" && data.len() > 26 {
        Some("image/bmp")
    } else if at(0..4) == b"\x00\x00\x01\x00" && (lower.ends_with(".ico") || lower.ends_with(".cur")) {
        Some("image/x-icon")
    } else if at(4..12) == b"ftypavif" || at(4..12) == b"ftypavis" {
        Some("image/avif")
    } else if at(0..4) == b"II*\x00" || at(0..4) == b"MM\x00*" {
        Some("image/tiff")
    } else {
        None
    };
    if let Some(kind) = image {
        return Some(PreviewKind::Image(kind));
    }
    if head.starts_with(b"%PDF-") {
        return Some(PreviewKind::Pdf);
    }
    if head.starts_with(b"PK\x03\x04")
        && let Some((_, office)) = PREVIEW_OFFICE.iter().find(|(e, _)| lower.ends_with(e))
    {
        return Some(PreviewKind::Office(*office));
    }
    let utf16 = head.starts_with(b"\xff\xfe") || head.starts_with(b"\xfe\xff");
    if !utf16 && data[..data.len().min(8192)].contains(&0) {
        return None;
    }
    if lower.ends_with(".svg") {
        return Some(PreviewKind::Image("image/svg+xml"));
    }
    if ends_with_any(&lower, PREVIEW_HTML) {
        return Some(PreviewKind::Html);
    }
    ends_with_any(&lower, PREVIEW_TEXT).then_some(PreviewKind::Text)
}

/// 编码不明的文本：BOM、声明的字符集、UTF-8、GB18030，最后 UTF-8 替换。
pub fn decode_text(raw: &[u8], declared: Option<&str>) -> String {
    if raw.starts_with(b"\xff\xfe") || raw.starts_with(b"\xfe\xff") {
        let encoding = if raw[0] == 0xff {
            charset::Charset::for_label(b"utf-16le")
        } else {
            charset::Charset::for_label(b"utf-16be")
        };
        if let Some(e) = encoding {
            return e.decode_with_bom_removal(raw).0.into_owned();
        }
    }
    let raw_no_bom = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let labels = declared.into_iter().chain(["utf-8", "gb18030"]);
    for label in labels {
        if let Some(e) = charset::Charset::for_label(label.as_bytes()) {
            let (text, had_errors) = e.decode_without_bom_handling(raw_no_bom);
            if !had_errors {
                return text.into_owned();
            }
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

fn declared_charset(raw: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&raw[..raw.len().min(4096)]).to_lowercase();
    let mut rest = head.as_str();
    while let Some(i) = rest.find("<meta") {
        rest = &rest[i..];
        let end = rest.find('>').unwrap_or(rest.len());
        if let Some(c) = rest[..end].find("charset=") {
            let value: String = rest[c + 8..end]
                .trim_start_matches(['"', '\''])
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
                .collect();
            if !value.is_empty() {
                return Some(value);
            }
        }
        rest = &rest[end..];
    }
    None
}

/// 转换后文档里的 `src="cid:..."` 换成 data: URI；找不到的图片整个 src 去掉。
fn with_images(source: &str, images: &HashMap<String, (String, Vec<u8>)>) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(i) = rest.find("src=") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 4..];
        let quote = after.chars().next().filter(|q| *q == '"' || *q == '\'');
        let replaced = quote.and_then(|q| {
            let inner = after[1..].strip_prefix("cid:")?;
            let end = inner.find(q)?;
            let cid = &inner[..end];
            let tag = match images.get(cid) {
                Some((kind, bytes)) => format!("src={q}data:{kind};base64,{}{q}", STANDARD.encode(bytes)),
                None => String::new(),
            };
            Some((tag, 1 + 4 + end + 1))
        });
        match replaced {
            Some((tag, used)) => {
                out.push_str(&tag);
                rest = &after[used..];
            }
            None => {
                out.push_str("src=");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn has_remote_images(html: &str) -> bool {
    let lower = html.to_lowercase();
    lower.match_indices("<img").any(|(i, _)| {
        let tag = &lower[i..lower[i..].find('>').map_or(lower.len(), |e| i + e)];
        tag.contains("src=\"http://")
            || tag.contains("src=\"https://")
            || tag.contains("src='http://")
            || tag.contains("src='https://")
    })
}

impl Mail {
    /// 附件的字节。`invite.ics` 是会议邀请的日历部分（只限未加密的邮件）。
    /// 按需下载的大邮件从服务器取单个部分。
    pub fn attachment(&self, mid: &str, part: &str) -> AppResult<Attachment> {
        let document = self.document(mid)?;
        if part == INVITE_PART {
            let found = if document.doc.encryption_state == EncryptionState::None {
                self.cache.get_body(mid).ok().flatten().and_then(|raw| hy_mime::icalendar::calendar_part(&raw))
            } else {
                None
            };
            let (data, name, _, _) = found.ok_or(ErrorCode::MessageUnavailable)?;
            let name = if name.is_empty() { INVITE_PART.to_owned() } else { name };
            return Ok(Attachment { name, media_type: "text/calendar".into(), data });
        }
        let info = document.doc.attachments.iter().find(|a| a.part_id == part).ok_or(ErrorCode::MessageUnavailable)?;
        let data = match document.doc.attachment_payloads.get(part) {
            Some(d) => d.clone(),
            None if document.is_parted() => {
                let (remote, mailbox) = self.locate(mid);
                self.server.fetch_part(&remote, part, &crate::folders::mailbox_arg(mailbox.as_deref())?)?
            }
            None => return Err(ErrorCode::MessageUnavailable.into()),
        };
        Ok(Attachment { name: info.name.clone(), media_type: info.media_type.clone(), data })
    }

    /// 应用内预览。TIFF 要宿主转成 PNG（`convert_image`）；做不到、损坏、加密或超限的都是 PreviewUnavailable。
    pub fn attachment_preview(
        &self,
        mid: &str,
        part: &str,
        convert_image: Option<&ConvertImage>,
    ) -> AppResult<Preview> {
        let Attachment { name, data, .. } = self.attachment(mid, part)?;
        preview(name, data, convert_image)
    }
}

/// 附件字节 → 预览（不联网、不落盘）。
pub fn preview(name: String, data: Vec<u8>, convert_image: Option<&ConvertImage>) -> AppResult<Preview> {
    let size = data.len();
    let unavailable = || hy_core::error::AppError::new(ErrorCode::PreviewUnavailable);
    match preview_kind(&name, &data).ok_or_else(unavailable)? {
        PreviewKind::Pdf if size <= PREVIEW_PDF_LIMIT => Ok(Preview::Pdf { name, size }),
        PreviewKind::Image(kind) if size <= PREVIEW_IMAGE_LIMIT => {
            let (bytes, kind) = match kind {
                "image/svg+xml" => (hy_preview::sanitize_svg(&data).map_err(|_| unavailable())?.into_bytes(), kind),
                "image/tiff" => {
                    let png = convert_image.and_then(|f| f(&data)).filter(|p| !p.is_empty()).ok_or_else(unavailable)?;
                    (png, "image/png")
                }
                _ => (data, kind),
            };
            Ok(Preview::Image { name, size, data: format!("data:{kind};base64,{}", STANDARD.encode(bytes)) })
        }
        PreviewKind::Text => {
            let text = decode_text(&data[..size.min(PREVIEW_TEXT_LIMIT)], None);
            Ok(Preview::Text { name, size, text, truncated: size > PREVIEW_TEXT_LIMIT })
        }
        PreviewKind::Html if size <= PREVIEW_HTML_LIMIT => {
            let declared = declared_charset(&data);
            let html = hy_mime::sanitize_rich_html(&decode_text(&data, declared.as_deref()), &HashMap::new(), true);
            let remote = has_remote_images(&html);
            Ok(Preview::Html { name, size, doc: "html", html, has_remote_images: Some(remote), truncated: None })
        }
        PreviewKind::Office(Office::Xlsx) if size <= PREVIEW_OFFICE_LIMIT => {
            Ok(Preview::Sheet { name, size, sheets: hy_preview::xlsx_sheets(&data).map_err(|_| unavailable())? })
        }
        PreviewKind::Office(office @ (Office::Docx | Office::Pptx)) if size <= PREVIEW_OFFICE_LIMIT => {
            let rendered =
                if office == Office::Docx { hy_preview::docx_html(&data) } else { hy_preview::pptx_html(&data) }
                    .map_err(|_| unavailable())?;
            let html =
                with_images(&hy_mime::sanitize_rich_html(&rendered.html, &rendered.images, false), &rendered.images);
            let doc = if office == Office::Docx { "docx" } else { "pptx" };
            Ok(Preview::Html { name, size, doc, html, has_remote_images: None, truncated: Some(rendered.truncated) })
        }
        _ => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_come_from_bytes_first() {
        assert_eq!(preview_kind("photo.txt", b"\x89PNG\r\n\x1a\n...."), Some(PreviewKind::Image("image/png")));
        assert_eq!(preview_kind("a.pdf", b"not a pdf"), None);
        assert_eq!(preview_kind("a.docx", b"PK\x03\x04rest"), Some(PreviewKind::Office(Office::Docx)));
        assert_eq!(preview_kind("a.txt", b"bin\x00ary"), None);
        assert_eq!(preview_kind("Notes.MD", b"# hi"), Some(PreviewKind::Text));
        assert_eq!(preview_kind("x.svg", b"<svg/>"), Some(PreviewKind::Image("image/svg+xml")));
    }

    #[test]
    fn programs_are_blocked_even_with_trailing_dots() {
        assert!(is_blocked_open("setup.EXE"));
        assert!(is_blocked_open("run.bat. . "));
        assert!(!is_blocked_open("report.pdf"));
        assert!(is_attached_mail("fwd.EML", "") && is_attached_mail("x", "message/RFC822"));
    }

    #[test]
    fn text_decoding_and_images() {
        assert_eq!(decode_text(b"\xef\xbb\xbfhi", None), "hi");
        assert_eq!(decode_text(b"\xd6\xd0\xce\xc4", None), "中文");
        assert_eq!(decode_text(b"\xff\xfeh\x00i\x00", None), "hi");
        assert_eq!(declared_charset(b"<meta charset=\"GBK\">").as_deref(), Some("gbk"));
        let images = HashMap::from([("i1".to_owned(), ("image/png".to_owned(), vec![1, 2]))]);
        assert_eq!(
            with_images("<img src=\"cid:i1\"><img src='cid:gone'>", &images),
            "<img src=\"data:image/png;base64,AQI=\"><img >"
        );
        let text = preview("a.txt".into(), b"hello".to_vec(), None);
        assert!(matches!(text, Ok(Preview::Text { ref text, truncated: false, .. }) if text == "hello"));
        assert!(preview("a.tif".into(), b"II*\x00rest".to_vec(), None).is_err(), "tiff needs the host");
    }
}

/// 附件速读的上限：每个文件、全部、文件大小、文件数。
pub const AI_FILE_CHARS: usize = 4000;
pub const AI_TOTAL_CHARS: usize = 8000;
const AI_FILE_BYTES: usize = 30 * 1024 * 1024;
const AI_FILES: usize = 5;

/// 给 AI 的附件文字（「总结这封」、问邮箱）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentText {
    pub name: String,
    pub text: String,
    pub truncated: bool,
}

/// PDF 文字由宿主提供（原版用 QtPdf）；没有就只给文件名。
pub type PdfText<'a> = &'a dyn Fn(&[u8]) -> Option<String>;

fn readable_text(name: &str, data: &[u8], pdf: Option<PdfText<'_>>) -> Option<String> {
    match preview_kind(name, data)? {
        PreviewKind::Pdf => pdf.and_then(|f| f(data)),
        PreviewKind::Text => Some(decode_text(&data[..data.len().min(AI_FILE_CHARS * 4)], None)),
        PreviewKind::Office(Office::Docx) => hy_preview::docx_html(data).ok().map(|d| hy_mime::html_to_text(&d.html)),
        PreviewKind::Office(Office::Pptx) => hy_preview::pptx_html(data).ok().map(|d| hy_mime::html_to_text(&d.html)),
        PreviewKind::Office(Office::Xlsx) => hy_preview::xlsx_sheets(data).ok().map(|sheets| {
            sheets
                .iter()
                .filter(|s| !s.html.is_empty())
                .map(|s| format!("【{}】\n{}", s.name, hy_mime::html_to_text(&s.html)))
                .collect::<Vec<_>>()
                .join("\n")
        }),
        // 图片、HTML 附件、压缩包、损坏或加密的文件：AI 只得到文件名。
        _ => None,
    }
}

/// 有可读文字的附件，按顺序；附件文字也是邮件内容：不可信，只取看得见的文字，有上限。
pub fn attachment_texts(doc: &hy_mime::MessageDocument, pdf: Option<PdfText<'_>>, total: usize) -> Vec<AttachmentText> {
    let mut out = Vec::new();
    let mut left = total;
    for info in &doc.attachments {
        if left == 0 || out.len() >= AI_FILES {
            break;
        }
        let Some(data) =
            doc.attachment_payloads.get(&info.part_id).filter(|d| !d.is_empty() && d.len() <= AI_FILE_BYTES)
        else {
            continue;
        };
        let text = hy_core::text::tidy(&readable_text(&info.name, data, pdf).unwrap_or_default());
        if text.is_empty() {
            continue;
        }
        let cap = AI_FILE_CHARS.min(left);
        let count = text.chars().count();
        out.push(AttachmentText {
            name: info.name.clone(),
            text: text.chars().take(cap).collect(),
            truncated: count > cap,
        });
        left -= count.min(cap);
    }
    out
}

/// 存到本机时用的 Windows 安全文件名（保留扩展名）。和原系统 safe_file_name 相同。
pub fn safe_file_name(name: &str) -> String {
    let replaced: String =
        name.chars().map(|c| if "<>:\"/\\|?*".contains(c) || u32::from(c) < 0x20 { '_' } else { c }).collect();
    let name = replaced.replace(',', "，");
    let name = name.trim().trim_end_matches(['.', ' ']);
    let (stem, ext) = match name.rfind('.') {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => (name, ""),
    };
    let reserved = {
        let s = stem.trim().to_lowercase();
        matches!(s.as_str(), "con" | "prn" | "aux" | "nul")
            || ((s.starts_with("com") || s.starts_with("lpt"))
                && s.len() == 4
                && s[3..].chars().all(|c| c.is_ascii_digit()))
    };
    let stem = if reserved { format!("_{stem}") } else { stem.to_owned() };
    let ext: String = ext.chars().take(16).collect();
    let stem = if stem.is_empty() { "附件".to_owned() } else { stem };
    let keep = 120usize.saturating_sub(ext.chars().count()).max(1);
    let stem: String = stem.chars().take(keep).collect();
    if ext.is_empty() { stem } else { format!("{stem}.{ext}") }
}

#[cfg(test)]
mod safe_name_tests {
    use super::safe_file_name;

    #[test]
    fn names_are_safe_on_windows() {
        assert_eq!(safe_file_name("a/b:c, d.txt. "), "a_b_c， d.txt");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name(""), "附件");
        assert_eq!(safe_file_name(".bashrc"), "附件.bashrc");
        assert_eq!((safe_file_name("com1"), safe_file_name("com12")), ("_com1".into(), "com12".into()));
        assert_eq!(safe_file_name(&format!("{}.pdf", "x".repeat(130))).len(), 121); // 与原系统相同：主干 117 + ".pdf"
    }
}
