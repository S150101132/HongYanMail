//! SVG 清洗：去除脚本、事件处理器与外部引用，只保留自包含的矢量图（供 `<img src="data:...">` 显示）。

use crate::package::{OfficeError, compile_regex, decode_xml_bytes, parse_xml};
use regex::Regex;
use roxmltree::{Attribute, Node};
use std::fmt::Write;
use std::sync::LazyLock;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

const SVG_DROP: [&str; 9] =
    ["script", "foreignObject", "iframe", "object", "embed", "audio", "video", "handler", "listener"];

fn is_dropped_tag(name: &str) -> bool {
    SVG_DROP.contains(&name)
}

/// 检测是否存在指向文档外部的 `url(...)`（仅放行 `url(#id)` 片段引用）。
fn has_external_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("url(") {
        let mut i = pos + rel + 4;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
            i += 1;
        }
        if bytes.get(i) != Some(&b'#') {
            return true;
        }
        pos = i;
    }
    false
}

fn keep_attr(attr: Attribute<'_, '_>) -> bool {
    static DATA_IMAGE: LazyLock<Regex> =
        LazyLock::new(|| compile_regex(r"(?i)^data:image/(png|jpeg|gif|webp);base64,"));
    let name = attr.name().to_ascii_lowercase();
    let value = attr.value().trim();
    if name.starts_with("on") {
        return false;
    }
    if name == "href" && !(value.starts_with('#') || DATA_IMAGE.is_match(value)) {
        return false;
    }
    if value.to_ascii_lowercase().contains("url(") && has_external_url(value) {
        return false;
    }
    true
}

fn bad_style(text: &str) -> bool {
    text.to_ascii_lowercase().contains("@import") || has_external_url(text)
}

fn escape_xml_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_xml_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

struct NsTable<'a> {
    has_svg: bool,
    has_xlink: bool,
    extra: Vec<&'a str>,
}

impl<'a> NsTable<'a> {
    fn collect<'input>(root: Node<'a, 'input>) -> Self {
        let mut table = Self { has_svg: false, has_xlink: false, extra: Vec::new() };
        table.walk(root);
        table
    }

    fn record_ns(&mut self, uri: &'a str, is_attr: bool) {
        if uri == XML_NS {
            return;
        }
        if uri == SVG_NS && !is_attr {
            self.has_svg = true;
            return;
        }
        if uri == XLINK_NS {
            self.has_xlink = true;
            return;
        }
        if !self.extra.contains(&uri) {
            self.extra.push(uri);
        }
    }

    fn walk<'input>(&mut self, node: Node<'a, 'input>) {
        if !node.is_element() || is_dropped_tag(node.tag_name().name()) {
            return;
        }
        if let Some(uri) = node.tag_name().namespace() {
            self.record_ns(uri, false);
        }
        for attr in node.attributes().filter(|&a| keep_attr(a)) {
            if let Some(uri) = attr.namespace() {
                self.record_ns(uri, true);
            }
        }
        for child in node.children() {
            if child.is_element() {
                self.walk(child);
            }
        }
    }

    fn prefix(&self, uri: &str, is_attr: bool) -> Option<String> {
        if uri == XML_NS {
            return Some("xml".to_owned());
        }
        if uri == SVG_NS && !is_attr {
            return None;
        }
        if uri == XLINK_NS {
            return Some("xlink".to_owned());
        }
        self.extra.iter().position(|&u| u == uri).map(|i| format!("ns{i}"))
    }
}

fn write_element(node: Node<'_, '_>, ns: &NsTable<'_>, is_root: bool, out: &mut String) {
    let local = node.tag_name().name();
    if is_dropped_tag(local) {
        return;
    }
    let qname = match node.tag_name().namespace().and_then(|u| ns.prefix(u, false)) {
        Some(p) => format!("{p}:{local}"),
        None => local.to_owned(),
    };
    out.push('<');
    out.push_str(&qname);
    if is_root {
        if ns.has_svg {
            out.push_str(r#" xmlns="http://www.w3.org/2000/svg""#);
        }
        if ns.has_xlink {
            out.push_str(r#" xmlns:xlink="http://www.w3.org/1999/xlink""#);
        }
        for (i, uri) in ns.extra.iter().enumerate() {
            let _ = write!(out, " xmlns:ns{i}=\"");
            escape_xml_attr(uri, out);
            out.push('"');
        }
    }
    for attr in node.attributes().filter(|&a| keep_attr(a)) {
        out.push(' ');
        if let Some(p) = attr.namespace().and_then(|u| ns.prefix(u, true)) {
            out.push_str(&p);
            out.push(':');
        }
        out.push_str(attr.name());
        out.push_str("=\"");
        escape_xml_attr(attr.value(), out);
        out.push('"');
    }

    if local == "style" {
        let mut css = String::new();
        for child in node.children().filter(Node::is_text) {
            css.push_str(child.text().unwrap_or(""));
        }
        if css.is_empty() || bad_style(&css) {
            out.push_str(" />");
        } else {
            out.push('>');
            escape_xml_text(&css, out);
            let _ = write!(out, "</{qname}>");
        }
        return;
    }

    let has_content = node.children().any(|c| {
        (c.is_element() && !is_dropped_tag(c.tag_name().name())) || (c.is_text() && !c.text().unwrap_or("").is_empty())
    });
    if !has_content {
        out.push_str(" />");
        return;
    }
    out.push('>');
    for child in node.children() {
        if child.is_element() {
            write_element(child, ns, false, out);
        } else if child.is_text() {
            escape_xml_text(child.text().unwrap_or(""), out);
        }
    }
    let _ = write!(out, "</{qname}>");
}

/// 清洗 SVG 字节并返回安全、自包含的 SVG XML 字符串。
pub fn sanitize_svg(data: &[u8]) -> Result<String, OfficeError> {
    let text = decode_xml_bytes(data)?;
    let doc = parse_xml(&text)?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(OfficeError::NotSvg);
    }
    let ns = NsTable::collect(root);
    let mut out = String::with_capacity(text.len());
    write_element(root, &ns, true, &mut out);
    Ok(out)
}
