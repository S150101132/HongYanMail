//! Word 文档（.docx / .docm）→ 安全 HTML 与内嵌图片表。

use crate::package::{
    CidImages, MAX_HTML_CHARS, MAX_IMAGE_BYTES, OfficeError, Package, RelMap, RenderedDocument, attr, escape_html,
    format_g, is_ascii_digits, kid, kids, on, parse_xml, rid,
};
use crate::xlsx::column_letters;
use roxmltree::Node;
use std::collections::HashMap;
use std::fmt::Write;

const CN_DIGITS: [char; 10] = ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
const ROMAN: [(i64, &str); 13] = [
    (1000, "m"),
    (900, "cm"),
    (500, "d"),
    (400, "cd"),
    (100, "c"),
    (90, "xc"),
    (50, "l"),
    (40, "xl"),
    (10, "x"),
    (9, "ix"),
    (5, "v"),
    (4, "iv"),
    (1, "i"),
];

fn highlight_color(name: &str) -> Option<&'static str> {
    match name {
        "yellow" => Some("#ffff00"),
        "green" => Some("#00ff00"),
        "cyan" => Some("#00ffff"),
        "magenta" => Some("#ff00ff"),
        "blue" => Some("#0000ff"),
        "red" => Some("#ff0000"),
        "darkBlue" => Some("#000080"),
        "darkCyan" => Some("#008080"),
        "darkGreen" => Some("#008000"),
        "darkMagenta" => Some("#800080"),
        "darkRed" => Some("#800000"),
        "darkYellow" => Some("#808000"),
        "darkGray" => Some("#808080"),
        "lightGray" => Some("#c0c0c0"),
        "black" => Some("#000000"),
        "white" => Some("#ffffff"),
        _ => None,
    }
}

fn chinese(n: i64) -> String {
    if !(1..100).contains(&n) {
        return n.to_string();
    }
    let (tens, ones) = ((n / 10) as usize, (n % 10) as usize);
    let mut out = String::new();
    if tens > 0 {
        if tens != 1 {
            out.push(CN_DIGITS[tens]);
        }
        out.push('十');
    }
    if ones > 0 || tens == 0 {
        out.push(CN_DIGITS[ones]);
    }
    out
}

fn roman(mut n: i64) -> String {
    let mut out = String::new();
    for (value, letters) in ROMAN {
        while n >= value {
            out.push_str(letters);
            n -= value;
        }
    }
    if out.is_empty() { n.to_string() } else { out }
}

fn counter(n: i64, fmt: &str) -> String {
    match fmt {
        "lowerLetter" => column_letters(n.max(1) as usize).to_ascii_lowercase(),
        "upperLetter" => column_letters(n.max(1) as usize),
        "lowerRoman" => roman(n),
        "upperRoman" => roman(n).to_ascii_uppercase(),
        "chineseCounting"
        | "chineseCountingThousand"
        | "ideographTraditional"
        | "japaneseCounting"
        | "taiwaneseCounting"
        | "ideographDigital"
        | "chineseLegalSimplified" => chinese(n),
        "decimalEnclosedCircle" if (1..=20).contains(&n) => {
            char::from_u32(0x2460 + (n as u32) - 1).map_or_else(|| n.to_string(), String::from)
        }
        _ => n.to_string(),
    }
}

fn is_hex6(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

type LevelSpec = (String, String, i64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum VMerge {
    None,
    Start,
    Continue,
}

struct TableCell<'a, 'input> {
    col: usize,
    span: usize,
    state: VMerge,
    el: Node<'a, 'input>,
    rows: usize,
}

struct Word<'a, 'b> {
    pkg: &'b mut Package<'a>,
    part: String,
    rels: RelMap,
    links: HashMap<String, String>,
    styles: HashMap<String, (Option<u8>, Option<String>)>,
    numbering: HashMap<String, HashMap<String, LevelSpec>>,
    counters: HashMap<String, HashMap<usize, i64>>,
    images: CidImages,
    budget: usize,
    size: usize,
    truncated: bool,
}

impl<'a, 'b> Word<'a, 'b> {
    fn new(pkg: &'b mut Package<'a>) -> Result<Self, OfficeError> {
        let part = pkg.main_part("word/document.xml")?;
        let rels = pkg.rels(&part)?;
        let links = pkg.external_links(&part)?;
        let mut word = Self {
            pkg,
            part,
            rels,
            links,
            styles: HashMap::new(),
            numbering: HashMap::new(),
            counters: HashMap::new(),
            images: HashMap::new(),
            budget: MAX_IMAGE_BYTES,
            size: 0,
            truncated: false,
        };
        let rel_list: Vec<(String, String)> = word.rels.values().cloned().collect();
        for (target, kind) in rel_list {
            if kind == "styles"
                && let Some(xml) = word.pkg.xml_text_opt(&target)?
            {
                word.load_styles(parse_xml(&xml)?.root_element());
            } else if kind == "numbering"
                && let Some(xml) = word.pkg.xml_text_opt(&target)?
            {
                word.load_numbering(parse_xml(&xml)?.root_element());
            }
        }
        Ok(word)
    }

    fn load_styles(&mut self, root: Node<'_, '_>) {
        for st in kids(root, "style") {
            let name = kid(st, "name").and_then(|n| attr(n, "val")).unwrap_or("").to_ascii_lowercase();
            let mut level = match name.as_str() {
                "heading 1" | "title" => Some(1),
                "heading 2" | "subtitle" => Some(2),
                "heading 3" => Some(3),
                "heading 4" => Some(4),
                "heading 5" => Some(5),
                "heading 6" => Some(6),
                _ => None,
            };
            let outline = kid(st, "pPr").and_then(|p| kid(p, "outlineLvl")).and_then(|o| attr(o, "val"));
            if level.is_none()
                && let Some(o) = outline
                && is_ascii_digits(o)
                && let Ok(v) = o.parse::<u8>()
                && v < 6
            {
                level = Some(v + 1);
            }
            if let Some(id) = attr(st, "styleId") {
                let base = kid(st, "basedOn").and_then(|b| attr(b, "val")).map(str::to_owned);
                self.styles.insert(id.to_owned(), (level, base));
            }
        }
    }

    fn heading(&self, style_id: Option<&str>) -> Option<u8> {
        let mut id = style_id?.to_owned();
        for _ in 0..8 {
            let (level, base) = self.styles.get(&id)?;
            if level.is_some() {
                return *level;
            }
            id = base.clone()?;
        }
        None
    }

    fn load_numbering(&mut self, root: Node<'_, '_>) {
        let mut abstract_nums: HashMap<String, HashMap<String, LevelSpec>> = HashMap::new();
        let mut nums: HashMap<String, String> = HashMap::new();
        for el in root.children().filter(Node::is_element) {
            match el.tag_name().name() {
                "abstractNum" => {
                    let mut levels = HashMap::new();
                    for lvl in kids(el, "lvl") {
                        let start = kid(lvl, "start")
                            .and_then(|s| attr(s, "val"))
                            .filter(|s| is_ascii_digits(s))
                            .and_then(|s| s.parse::<i64>().ok())
                            .unwrap_or(1);
                        let fmt = kid(lvl, "numFmt").and_then(|n| attr(n, "val")).unwrap_or("decimal").to_owned();
                        let text = kid(lvl, "lvlText").and_then(|n| attr(n, "val")).unwrap_or("").to_owned();
                        levels.insert(attr(lvl, "ilvl").unwrap_or("0").to_owned(), (fmt, text, start));
                    }
                    if let Some(id) = attr(el, "abstractNumId") {
                        abstract_nums.insert(id.to_owned(), levels);
                    }
                }
                "num" => {
                    if let (Some(num_id), Some(ab_id)) =
                        (attr(el, "numId"), kid(el, "abstractNumId").and_then(|n| attr(n, "val")))
                    {
                        nums.insert(num_id.to_owned(), ab_id.to_owned());
                    }
                }
                _ => {}
            }
        }
        self.numbering =
            nums.into_iter().map(|(num, ab)| (num, abstract_nums.get(&ab).cloned().unwrap_or_default())).collect();
    }

    fn marker(&mut self, num_id: &str, ilvl: usize) -> String {
        let Some(levels) = self.numbering.get(num_id).filter(|m| !m.is_empty()) else {
            return "\u{2022}".to_owned();
        };
        let (fmt, text, start) = match levels.get(&ilvl.to_string()) {
            Some((f, t, s)) => (f.as_str(), t.as_str(), *s),
            None => ("bullet", "", 1),
        };
        if fmt == "none" {
            return String::new();
        }
        if fmt == "bullet" {
            return "\u{2022}".to_owned();
        }
        let counts = self.counters.entry(num_id.to_owned()).or_default();
        let next = counts.get(&ilvl).copied().unwrap_or(start - 1) + 1;
        counts.insert(ilvl, next);
        counts.retain(|&k, _| k <= ilvl);
        if text.is_empty() {
            return format!("{}.", counter(next, fmt));
        }
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '%'
                && let Some(&d) = chars.peek()
                && ('1'..='9').contains(&d)
            {
                chars.next();
                let n = (d as u8 - b'1') as usize;
                let (lf_fmt, lf_start) =
                    levels.get(&n.to_string()).map(|(f, _, s)| (f.as_str(), *s)).unwrap_or(("decimal", 1));
                let val = counts.get(&n).copied().unwrap_or(lf_start);
                out.push_str(&counter(val, if n != ilvl { lf_fmt } else { fmt }));
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn image(&mut self, id: &str, cx: Option<&str>) -> Result<String, OfficeError> {
        let Some(target) = self.rels.get(id).map(|(t, _)| t.clone()) else {
            return Ok(String::new());
        };
        let Some(found) = self.pkg.image(&target, &mut self.budget)? else {
            return Ok(String::new());
        };
        let cid = format!("img{}@office", self.images.len() + 1);
        self.images.insert(cid.clone(), found);
        let width = match cx.filter(|s| is_ascii_digits(s)).and_then(|s| s.parse::<u64>().ok()) {
            Some(v) => format!(r#" width="{}""#, (v / 9525).clamp(8, 1600)),
            None => String::new(),
        };
        Ok(format!(r#"<img src="cid:{cid}"{width} alt="">"#))
    }

    fn run(&mut self, r: Node<'_, '_>) -> Result<String, OfficeError> {
        let pr = kid(r, "rPr");
        let mut body = String::new();
        for child in r.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "t" => body.push_str(&escape_html(child.text().unwrap_or(""))),
                "tab" => body.push('\u{2003}'),
                "br" | "cr" => body.push_str(if attr(child, "type") == Some("page") { "<hr>" } else { "<br>" }),
                "drawing" | "pict" | "object" => {
                    let mut cx = None;
                    for el in child.descendants().filter(Node::is_element) {
                        match el.tag_name().name() {
                            "extent" => cx = attr(el, "cx"),
                            "blip" => {
                                if let Some(id) = rid(el, "embed") {
                                    body.push_str(&self.image(id, cx)?);
                                }
                            }
                            "imagedata" => {
                                if let Some(id) = rid(el, "id") {
                                    body.push_str(&self.image(id, None)?);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "sym" => {
                    if let Some(hex) = attr(child, "char")
                        && hex.len() == 4
                        && hex.bytes().all(|b| b.is_ascii_hexdigit())
                        && let Ok(code) = u32::from_str_radix(hex, 16)
                        && code < 0xF000
                        && let Some(ch) = char::from_u32(code)
                    {
                        let mut buf = [0u8; 4];
                        body.push_str(&escape_html(ch.encode_utf8(&mut buf)));
                    }
                }
                _ => {}
            }
        }
        let Some(pr) = pr.filter(|_| !body.is_empty()) else {
            return Ok(body);
        };
        if on(kid(pr, "b")) {
            body = format!("<b>{body}</b>");
        }
        if on(kid(pr, "i")) {
            body = format!("<i>{body}</i>");
        }
        if let Some(u) = kid(pr, "u")
            && attr(u, "val").unwrap_or("single") != "none"
        {
            body = format!("<u>{body}</u>");
        }
        if on(kid(pr, "strike")) || on(kid(pr, "dstrike")) {
            body = format!("<s>{body}</s>");
        }
        match kid(pr, "vertAlign").and_then(|v| attr(v, "val")) {
            Some("superscript") => body = format!("<sup>{body}</sup>"),
            Some("subscript") => body = format!("<sub>{body}</sub>"),
            _ => {}
        }
        let mut styles = Vec::new();
        let color = kid(pr, "color").and_then(|c| attr(c, "val")).unwrap_or("");
        if is_hex6(color) && !color.eq_ignore_ascii_case("000000") {
            styles.push(format!("color:#{color}"));
        }
        let size = kid(pr, "sz").and_then(|s| attr(s, "val")).unwrap_or("");
        if is_ascii_digits(size)
            && let Ok(sz) = size.parse::<u32>()
            && (8..=400).contains(&sz)
            && sz != 21
            && sz != 22
        {
            styles.push(format!("font-size:{}pt", format_g(f64::from(sz) / 2.0, 6)));
        }
        let mark = kid(pr, "highlight").and_then(|h| attr(h, "val")).and_then(highlight_color);
        let shade = kid(pr, "shd").and_then(|s| attr(s, "fill")).unwrap_or("");
        if let Some(m) = mark {
            styles.push(format!("background:{m}"));
        } else if is_hex6(shade) && !shade.eq_ignore_ascii_case("FFFFFF") {
            styles.push(format!("background:#{shade}"));
        }
        if styles.is_empty() { Ok(body) } else { Ok(format!(r#"<span style="{}">{body}</span>"#, styles.join(";"))) }
    }

    fn inline(&mut self, el: Node<'_, '_>) -> Result<String, OfficeError> {
        let mut out = String::new();
        for child in el.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "r" => out.push_str(&self.run(child)?),
                "hyperlink" => {
                    let inner = self.inline(child)?;
                    let url = rid(child, "id").and_then(|id| self.links.get(id)).cloned();
                    if let Some(url) = url
                        && !inner.is_empty()
                    {
                        let _ = write!(out, r#"<a href="{}">{inner}</a>"#, escape_html(&url));
                    } else {
                        out.push_str(&inner);
                    }
                }
                "ins" | "smartTag" | "fldSimple" | "customXml" | "bdo" | "dir" => {
                    out.push_str(&self.inline(child)?);
                }
                "sdt" => {
                    out.push_str(&self.inline(kid(child, "sdtContent").unwrap_or(child))?);
                }
                _ => {}
            }
        }
        Ok(out)
    }

    fn paragraph(&mut self, p: Node<'_, '_>) -> Result<String, OfficeError> {
        let pr = kid(p, "pPr");
        let mut body = self.inline(p)?;
        let level = pr.and_then(|pr| self.heading(kid(pr, "pStyle").and_then(|s| attr(s, "val"))));
        let mut styles = Vec::new();
        match pr.and_then(|pr| kid(pr, "jc")).and_then(|j| attr(j, "val")) {
            Some("center") => styles.push("text-align:center".to_owned()),
            Some("right" | "end") => styles.push("text-align:right".to_owned()),
            Some("both" | "distribute") => styles.push("text-align:justify".to_owned()),
            _ => {}
        }
        let num = pr.and_then(|pr| kid(pr, "numPr"));
        if let Some(num) = num
            && let Some(num_id) = kid(num, "numId").and_then(|n| attr(n, "val"))
            && num_id != "0"
        {
            let ilvl = kid(num, "ilvl")
                .and_then(|n| attr(n, "val"))
                .filter(|s| is_ascii_digits(s))
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let marker = self.marker(num_id, ilvl.min(8));
            styles.push(format!("margin-left:{}em", format_g(1.6 * (ilvl + 1) as f64, 6)));
            if !marker.is_empty() {
                body = format!("{}\u{2002}{body}", escape_html(&marker));
            }
        }
        let style = if styles.is_empty() { String::new() } else { format!(r#" style="{}""#, styles.join(";")) };
        let inner = if body.is_empty() { "<br>" } else { &body };
        Ok(match (level, num) {
            (Some(lvl), None) => format!("<h{lvl}{style}>{inner}</h{lvl}>"),
            _ => format!("<p{style}>{inner}</p>"),
        })
    }

    fn table(&mut self, tbl: Node<'_, '_>) -> Result<String, OfficeError> {
        let mut rows: Vec<Vec<TableCell<'_, '_>>> = Vec::new();
        for tr in kids(tbl, "tr") {
            let mut row = Vec::new();
            let mut col = 0usize;
            for tc in kids(tr, "tc") {
                let pr = kid(tc, "tcPr");
                let span = pr
                    .and_then(|p| kid(p, "gridSpan"))
                    .and_then(|g| attr(g, "val"))
                    .filter(|s| is_ascii_digits(s))
                    .and_then(|s| s.parse::<usize>().ok())
                    .map_or(1, |v| v.clamp(1, 100));
                let state = match pr.and_then(|p| kid(p, "vMerge")) {
                    None => VMerge::None,
                    Some(m) if attr(m, "val") == Some("restart") => VMerge::Start,
                    Some(_) => VMerge::Continue,
                };
                row.push(TableCell { col, span, state, el: tc, rows: 1 });
                col += span;
            }
            rows.push(row);
        }
        for r in 0..rows.len() {
            let cont_cols: Vec<usize> = rows[r].iter().filter(|c| c.state == VMerge::Continue).map(|c| c.col).collect();
            for col in cont_cols {
                for above in (0..r).rev() {
                    let Some(origin) = rows[above].iter_mut().find(|c| c.col == col) else {
                        break;
                    };
                    if origin.state != VMerge::Continue {
                        origin.rows += 1;
                        break;
                    }
                }
            }
        }
        let mut out = String::from(r#"<table class="wt">"#);
        for row in &rows {
            out.push_str("<tr>");
            for cell in row {
                if cell.state == VMerge::Continue {
                    continue;
                }
                out.push_str("<td");
                if cell.span > 1 {
                    let _ = write!(out, r#" colspan="{}""#, cell.span);
                }
                if cell.rows > 1 {
                    let _ = write!(out, r#" rowspan="{}""#, cell.rows);
                }
                out.push('>');
                out.push_str(&self.blocks(cell.el)?);
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</table>");
        Ok(out)
    }

    fn blocks(&mut self, el: Node<'_, '_>) -> Result<String, OfficeError> {
        let mut out = String::new();
        for child in el.children().filter(Node::is_element) {
            if self.size > MAX_HTML_CHARS {
                self.truncated = true;
                break;
            }
            let chunk = match child.tag_name().name() {
                "p" => self.paragraph(child)?,
                "tbl" => self.table(child)?,
                "sdt" | "customXml" => self.blocks(kid(child, "sdtContent").unwrap_or(child))?,
                _ => continue,
            };
            self.size += chunk.chars().count();
            out.push_str(&chunk);
        }
        Ok(out)
    }
}

/// 读取 Word 文档并返回 HTML、内嵌图片表和截断标记。
pub fn docx_html(data: &[u8]) -> Result<RenderedDocument, OfficeError> {
    let mut pkg = Package::open(data)?;
    let mut word = Word::new(&mut pkg)?;
    let doc_xml = word.pkg.xml_text(&word.part)?;
    let doc = parse_xml(&doc_xml)?;
    let body = kid(doc.root_element(), "body").ok_or(OfficeError::Empty)?;
    let html = word.blocks(body)?;
    Ok(RenderedDocument { html, images: word.images, truncated: word.truncated })
}
