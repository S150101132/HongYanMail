//! OOXML 压缩包读取、XML 辅助与公共限制。
//!
//! 只读取 zip 内的 XML 与图片部件，不执行宏、不跟随外部关系、所有尺寸均受预算约束。

use regex::Regex;
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::fmt;
use std::io::{Cursor, Read};
use std::sync::LazyLock;
use zip::ZipArchive;

pub const MAX_PARTS: usize = 5000;
pub const MAX_PART_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 160 * 1024 * 1024;
/// 单个文档内全部图片的字节预算。
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// 生成的 HTML 字符上限，超出后截断（`truncated = true`）。
pub const MAX_HTML_CHARS: usize = 4 * 1024 * 1024;

const IMAGE_MAGIC: [(&[u8], &str); 4] = [
    (b"\x89PNG\r\n\x1a\n", "image/png"),
    (b"\xff\xd8\xff", "image/jpeg"),
    (b"GIF8", "image/gif"),
    (b"BM", "image/bmp"),
];

/// cid → (MIME 类型, 图片原始字节)。
pub type CidImages = HashMap<String, (String, Vec<u8>)>;

/// 关系表：`rId -> (包内目标路径, 关系类型短名)`。
pub type RelMap = HashMap<String, (String, String)>;

/// Office 文档（docx / pptx）转 HTML 的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedDocument {
    pub html: String,
    pub images: CidImages,
    pub truncated: bool,
}

/// Office / SVG 预览读取失败原因（不包含任何文件内容）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeError {
    /// 不是有效的 zip 包（包括加密/旧版 OLE 文档）。
    NotAPackage,
    /// 包内条目数超过 `MAX_PARTS`。
    TooManyParts,
    /// 缺少必需的部件或工作表。
    MissingPart,
    /// 单个部件或累计读取字节超过上限。
    TooLarge,
    /// 部件解压失败或 XML/SVG 损坏（含拒绝 DTD）。
    Damaged,
    /// 文档没有可显示的工作表、正文或幻灯片。
    Empty,
    /// 根元素不是 `<svg>`。
    NotSvg,
}

impl fmt::Display for OfficeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAPackage => "not a package",
            Self::TooManyParts => "too many parts",
            Self::MissingPart => "missing part",
            Self::TooLarge => "part too large",
            Self::Damaged => "damaged part",
            Self::Empty => "empty document",
            Self::NotSvg => "not SVG",
        })
    }
}

impl std::error::Error for OfficeError {}

pub(crate) fn compile_regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

/// 与 Python `html.escape(s, quote=True)` 一致的 HTML 转义。
pub(crate) fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// 按 Python `f'{x:.{sig}g}'` 规则格式化浮点数（有效数字 `sig` 位，去尾随零）。
pub(crate) fn format_g(x: f64, sig: usize) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".to_owned() } else { "0".to_owned() };
    }
    let neg = x.is_sign_negative();
    let prec = sig.saturating_sub(1);
    let sci = format!("{:.prec$e}", x.abs());
    let Some((mantissa, exp_str)) = sci.split_once('e') else {
        return sci;
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        return sci;
    };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if (-4..sig as i32).contains(&exp) {
        let digits: String = mantissa.chars().filter(|&c| c != '.').collect();
        if exp < 0 {
            out.push_str("0.");
            for _ in 0..(-exp - 1) {
                out.push('0');
            }
            out.push_str(digits.trim_end_matches('0'));
        } else {
            let int_len = (exp + 1) as usize;
            if int_len >= digits.len() {
                out.push_str(&digits);
                for _ in 0..(int_len - digits.len()) {
                    out.push('0');
                }
            } else {
                let (int_part, frac_part) = digits.split_at(int_len);
                out.push_str(int_part);
                let frac_trimmed = frac_part.trim_end_matches('0');
                if !frac_trimmed.is_empty() {
                    out.push('.');
                    out.push_str(frac_trimmed);
                }
            }
        }
    } else {
        let trimmed =
            if mantissa.contains('.') { mantissa.trim_end_matches('0').trim_end_matches('.') } else { mantissa };
        out.push_str(trimmed);
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        let abs_exp = exp.unsigned_abs();
        if abs_exp < 10 {
            out.push('0');
        }
        out.push_str(&abs_exp.to_string());
    }
    out
}

/// 按本地名取属性：优先无命名空间属性，其次任意命名空间（对齐 `office.py:_a`）。
pub(crate) fn attr<'a>(el: Node<'a, '_>, name: &str) -> Option<&'a str> {
    el.attributes()
        .find(|a| a.namespace().is_none() && a.name() == name)
        .or_else(|| el.attributes().find(|a| a.name() == name))
        .map(|a| a.value())
}

/// 仅取无命名空间属性（对齐 `Element.get`）。
pub(crate) fn plain_attr<'a>(el: Node<'a, '_>, name: &str) -> Option<&'a str> {
    el.attributes().find(|a| a.namespace().is_none() && a.name() == name).map(|a| a.value())
}

/// 关系 ID（`r:id` / `r:embed`）：只接受带命名空间的属性（对齐 `office.py:_rid`）。
pub(crate) fn rid<'a>(el: Node<'a, '_>, name: &str) -> Option<&'a str> {
    el.attributes().find(|a| a.namespace().is_some() && a.name() == name).map(|a| a.value())
}

pub(crate) fn kids<'a, 'input>(el: Node<'a, 'input>, name: &'static str) -> impl Iterator<Item = Node<'a, 'input>> {
    el.children().filter(move |c| c.is_element() && c.tag_name().name() == name)
}

pub(crate) fn kid<'a, 'input>(el: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    el.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

/// WordprocessingML 开关元素（`<w:b/>`、`<w:b w:val="0"/>`）。
pub(crate) fn on(el: Option<Node<'_, '_>>) -> bool {
    let Some(el) = el else { return false };
    let val = attr(el, "val").unwrap_or("true");
    !matches!(val.to_ascii_lowercase().as_str(), "0" | "false" | "none" | "off")
}

/// 按文件头魔数识别图片类型，不信任扩展名。
pub(crate) fn image_type(data: &[u8]) -> Option<&'static str> {
    let head = &data[..data.len().min(16)];
    for (magic, kind) in IMAGE_MAGIC {
        if head.starts_with(magic) {
            return Some(kind);
        }
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// 将 XML 字节转为 UTF-8 字符串，兼容 UTF-8 / UTF-16 BOM。
pub(crate) fn decode_xml_bytes(raw: &[u8]) -> Result<String, OfficeError> {
    if let Some(rest) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest).map(str::to_owned).map_err(|_| OfficeError::Damaged);
    }
    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false);
    }
    std::str::from_utf8(raw).map(str::to_owned).map_err(|_| OfficeError::Damaged)
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, OfficeError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(OfficeError::Damaged);
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| if little_endian { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) })
        .collect();
    String::from_utf16(&units).map_err(|_| OfficeError::Damaged)
}

/// 用 `roxmltree` 解析 XML（默认拒绝 DTD，防止实体展开攻击）。
pub(crate) fn parse_xml(text: &str) -> Result<Document<'_>, OfficeError> {
    Document::parse(text).map_err(|_| OfficeError::Damaged)
}

fn split_dir_file(part: &str) -> (&str, &str) {
    match part.rsplit_once('/') {
        Some((dir, file)) => (dir, file),
        None => ("", part),
    }
}

fn rels_path(part: &str) -> String {
    let (dir, file) = split_dir_file(part);
    if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") }
}

fn normpath(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if matches!(stack.last(), Some(prev) if *prev != "..") {
                    stack.pop();
                } else {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() { ".".to_owned() } else { stack.join("/") }
}

fn resolve_target(base: &str, target: &str) -> String {
    if target.starts_with('/') {
        target.trim_start_matches('/').to_owned()
    } else if base.is_empty() {
        normpath(target)
    } else {
        normpath(&format!("{base}/{target}"))
    }
}

/// 有字节预算限制的 OOXML zip 包读取器。
pub struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    /// 去掉前导 `/` 的部件名 → (zip 下标, 声明的未压缩字节数)。
    parts: HashMap<String, (usize, u64)>,
    budget: usize,
}

impl fmt::Debug for Package<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Package").field("parts", &self.parts.len()).field("budget", &self.budget).finish()
    }
}

impl<'a> Package<'a> {
    /// 打开内存中的 zip 包并索引目录，不解压任何部件。
    pub fn open(data: &'a [u8]) -> Result<Self, OfficeError> {
        let zip = ZipArchive::new(Cursor::new(data)).map_err(|_| OfficeError::NotAPackage)?;
        if zip.len() > MAX_PARTS {
            return Err(OfficeError::TooManyParts);
        }
        let mut parts = HashMap::with_capacity(zip.len());
        for idx in 0..zip.len() {
            let entry = zip.by_index_data(idx).map_err(|_| OfficeError::NotAPackage)?;
            let name = entry.name().map_err(|_| OfficeError::NotAPackage)?;
            parts.insert(name.trim_start_matches('/').to_owned(), (idx, entry.size()));
        }
        Ok(Self { zip, parts, budget: MAX_TOTAL_BYTES })
    }

    /// 调整剩余总读取字节预算（供测试或调用方收紧限制）。
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
    }

    /// 读取必需部件的原始字节。
    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, OfficeError> {
        self.read_opt(name)?.ok_or(OfficeError::MissingPart)
    }

    /// 读取可选部件的原始字节；缺失返回 `Ok(None)`，超预算返回 `TooLarge`。
    pub fn read_opt(&mut self, name: &str) -> Result<Option<Vec<u8>>, OfficeError> {
        let Some(&(idx, declared_size)) = self.parts.get(name) else {
            return Ok(None);
        };
        if declared_size > MAX_PART_BYTES as u64 || declared_size > self.budget as u64 {
            return Err(OfficeError::TooLarge);
        }
        // 既按目录声明扣减预算，也对实际解压流设上限，防伪造 zip 头炸弹。
        let cap = MAX_PART_BYTES.min(self.budget);
        let file = self.zip.by_index(idx).map_err(|_| OfficeError::Damaged)?;
        let mut buf = Vec::with_capacity((declared_size as usize).min(1024 * 1024));
        file.take(cap as u64 + 1).read_to_end(&mut buf).map_err(|_| OfficeError::Damaged)?;
        if buf.len() > cap {
            return Err(OfficeError::TooLarge);
        }
        let charged = buf.len().max(declared_size as usize);
        if charged > self.budget {
            return Err(OfficeError::TooLarge);
        }
        self.budget -= charged;
        Ok(Some(buf))
    }

    pub(crate) fn xml_text(&mut self, name: &str) -> Result<String, OfficeError> {
        let raw = self.read(name)?;
        decode_xml_bytes(&raw)
    }

    pub(crate) fn xml_text_opt(&mut self, name: &str) -> Result<Option<String>, OfficeError> {
        match self.read_opt(name)? {
            Some(raw) => decode_xml_bytes(&raw).map(Some),
            None => Ok(None),
        }
    }

    /// 解析部件的内部关系表（忽略 `TargetMode="External"`）。
    pub(crate) fn rels(&mut self, part: &str) -> Result<RelMap, OfficeError> {
        let (base, _) = split_dir_file(part);
        let Some(xml) = self.xml_text_opt(&rels_path(part))? else {
            return Ok(HashMap::new());
        };
        let doc = parse_xml(&xml)?;
        let mut found = HashMap::new();
        for rel in doc.root_element().children().filter(Node::is_element) {
            if plain_attr(rel, "TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external")) {
                continue;
            }
            let Some(id) = plain_attr(rel, "Id").filter(|s| !s.is_empty()) else {
                continue;
            };
            let target = resolve_target(base, plain_attr(rel, "Target").unwrap_or(""));
            let kind = plain_attr(rel, "Type").unwrap_or("").rsplit('/').next().unwrap_or("");
            found.insert(id.to_owned(), (target, kind.to_owned()));
        }
        Ok(found)
    }

    /// 从根关系表查找 `officeDocument` 主部件，找不到则退回默认路径。
    pub(crate) fn main_part(&mut self, default: &str) -> Result<String, OfficeError> {
        for (target, kind) in self.rels("")?.into_values() {
            if kind == "officeDocument" {
                return Ok(target);
            }
        }
        Ok(default.to_owned())
    }

    /// 读取部件里的外部 http(s) 超链接关系（`rId -> URL`）。
    pub(crate) fn external_links(&mut self, part: &str) -> Result<HashMap<String, String>, OfficeError> {
        static HTTP_URL: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"(?i)^https?://"));
        let Some(xml) = self.xml_text_opt(&rels_path(part))? else {
            return Ok(HashMap::new());
        };
        let doc = parse_xml(&xml)?;
        let mut found = HashMap::new();
        for rel in doc.root_element().children().filter(Node::is_element) {
            if !plain_attr(rel, "TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external")) {
                continue;
            }
            let Some(id) = plain_attr(rel, "Id") else { continue };
            let Some(target) = plain_attr(rel, "Target") else { continue };
            if HTTP_URL.is_match(target) {
                found.insert(id.to_owned(), target.to_owned());
            }
        }
        Ok(found)
    }

    /// 按图片字节预算读取图片部件；缺失、超预算或未知格式返回 `Ok(None)`。
    pub(crate) fn image(&mut self, target: &str, budget: &mut usize) -> Result<Option<(String, Vec<u8>)>, OfficeError> {
        let Some(&(_, declared_size)) = self.parts.get(target) else {
            return Ok(None);
        };
        if declared_size > *budget as u64 {
            return Ok(None);
        }
        let data = self.read(target)?;
        if data.len() > *budget {
            return Ok(None);
        }
        let Some(kind) = image_type(&data) else {
            return Ok(None);
        };
        *budget -= data.len();
        Ok(Some((kind.to_owned(), data)))
    }
}
