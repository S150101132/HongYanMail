//! PowerPoint 演示文稿（.pptx / .pptm）→ 安全 HTML 与内嵌图片表。

use crate::package::{
    CidImages, MAX_HTML_CHARS, MAX_IMAGE_BYTES, OfficeError, Package, RelMap, RenderedDocument, attr, escape_html,
    format_g, is_ascii_digits, kid, kids, parse_xml, rid,
};
use hy_core::i18n::pick;
use roxmltree::Node;
use std::collections::HashMap;
use std::fmt::Write;

struct SlideCtx<'a, 'b> {
    pkg: &'b mut Package<'a>,
    images: CidImages,
    budget: usize,
}

fn slide_paragraphs(body: Node<'_, '_>) -> String {
    let mut out = String::new();
    for p in kids(body, "p") {
        let mut text = String::new();
        for child in p.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "r" | "fld" => {
                    let mut run_text = String::new();
                    for t in kids(child, "t") {
                        run_text.push_str(t.text().unwrap_or(""));
                    }
                    text.push_str(&escape_html(&run_text));
                }
                "br" => text.push_str("<br>"),
                _ => {}
            }
        }
        if !text.trim().is_empty() {
            let lvl = kid(p, "pPr").and_then(|pr| attr(pr, "lvl")).unwrap_or("0");
            if is_ascii_digits(lvl)
                && let Ok(n) = lvl.parse::<usize>()
                && n > 0
            {
                let _ = write!(out, r#"<p style="margin-left:{}em">{text}</p>"#, format_g(1.5 * n as f64, 6));
            } else {
                let _ = write!(out, "<p>{text}</p>");
            }
        }
    }
    out
}

fn slide_shapes(
    tree: Node<'_, '_>,
    rels: &RelMap,
    ctx: &mut SlideCtx<'_, '_>,
    title: &mut Option<String>,
) -> Result<String, OfficeError> {
    let mut out = String::new();
    for shape in tree.children().filter(Node::is_element) {
        match shape.tag_name().name() {
            "sp" => {
                let ph = shape.descendants().find(|el| el.is_element() && el.tag_name().name() == "ph");
                let Some(body) = kid(shape, "txBody") else { continue };
                if ph.and_then(|p| attr(p, "type")).is_some_and(|t| matches!(t, "title" | "ctrTitle"))
                    && title.is_none()
                {
                    let mut t_buf = String::new();
                    for t in body.descendants().filter(|el| el.is_element() && el.tag_name().name() == "t") {
                        t_buf.push_str(&escape_html(t.text().unwrap_or("")));
                    }
                    *title = Some(t_buf);
                    continue;
                }
                out.push_str(&slide_paragraphs(body));
            }
            "grpSp" => out.push_str(&slide_shapes(shape, rels, ctx, title)?),
            "graphicFrame" => {
                let Some(tbl) = shape.descendants().find(|el| el.is_element() && el.tag_name().name() == "tbl") else {
                    continue;
                };
                out.push_str(r#"<table class="wt">"#);
                for tr in kids(tbl, "tr") {
                    out.push_str("<tr>");
                    for tc in kids(tr, "tc") {
                        if attr(tc, "hMerge").is_some_and(|v| !v.is_empty())
                            || attr(tc, "vMerge").is_some_and(|v| !v.is_empty())
                        {
                            continue;
                        }
                        out.push_str("<td");
                        for (html_attr, xml_attr) in [("colspan", "gridSpan"), ("rowspan", "rowSpan")] {
                            if let Some(v) = attr(tc, xml_attr)
                                && is_ascii_digits(v)
                                && let Ok(n) = v.parse::<usize>()
                                && (2..=100).contains(&n)
                            {
                                let _ = write!(out, r#" {html_attr}="{v}""#);
                            }
                        }
                        out.push('>');
                        if let Some(body) = kid(tc, "txBody") {
                            out.push_str(&slide_paragraphs(body));
                        }
                        out.push_str("</td>");
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</table>");
            }
            "pic" => {
                let blip = shape.descendants().find(|el| el.is_element() && el.tag_name().name() == "blip");
                let target = blip.and_then(|b| rid(b, "embed")).and_then(|id| rels.get(id)).map(|(t, _)| t.as_str());
                if let Some(target) = target
                    && let Some(found) = ctx.pkg.image(target, &mut ctx.budget)?
                {
                    let cid = format!("img{}@office", ctx.images.len() + 1);
                    ctx.images.insert(cid.clone(), found);
                    let _ = write!(out, r#"<p><img src="cid:{cid}" alt=""></p>"#);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// 读取演示文稿，按页输出标题、正文、表格和图片。
pub fn pptx_html(data: &[u8]) -> Result<RenderedDocument, OfficeError> {
    let mut pkg = Package::open(data)?;
    let part = pkg.main_part("ppt/presentation.xml")?;
    let pres_xml = pkg.xml_text(&part)?;
    let pres = parse_xml(&pres_xml)?;
    let rels = pkg.rels(&part)?;
    let order: Vec<String> = pres
        .root_element()
        .descendants()
        .filter(|s| s.is_element() && s.tag_name().name() == "sldId")
        .filter_map(|s| rid(s, "id").and_then(|id| rels.get(id)).map(|(t, _)| t.clone()))
        .filter(|t| !t.is_empty())
        .collect();

    let mut ctx = SlideCtx { pkg: &mut pkg, images: HashMap::new(), budget: MAX_IMAGE_BYTES };
    let mut out = String::new();
    let mut size = 0usize;
    let mut truncated = false;
    for (idx, target) in order.iter().enumerate() {
        if size > MAX_HTML_CHARS {
            truncated = true;
            break;
        }
        let slide_xml = ctx.pkg.xml_text(target)?;
        let slide = parse_xml(&slide_xml)?;
        let tree = slide.root_element().descendants().find(|el| el.is_element() && el.tag_name().name() == "spTree");
        let mut title = None;
        let body = if let Some(tree) = tree {
            let slide_rels = ctx.pkg.rels(target)?;
            slide_shapes(tree, &slide_rels, &mut ctx, &mut title)?
        } else {
            String::new()
        };
        let heading = match title.as_deref() {
            Some(t) if !t.trim().is_empty() => format!("<h2>{t}</h2>"),
            _ => String::new(),
        };
        let content = if !body.is_empty() {
            body
        } else if heading.is_empty() {
            format!(r#"<p class="empty">{}</p>"#, pick("（这一页没有文字）", "(No text on this page)"))
        } else {
            String::new()
        };
        let n = idx + 1;
        let section = format!(r#"<section class="slide"><div class="sn">{n}</div>{heading}{content}</section>"#);
        size += section.chars().count();
        out.push_str(&section);
    }
    if out.is_empty() {
        return Err(OfficeError::Empty);
    }
    Ok(RenderedDocument { html: out, images: ctx.images, truncated })
}
