//! HTML 白名单清洗，两级：
//! - `sanitize_html`：保守子集，无 CSS、无外部资源、无活动内容；
//! - `sanitize_rich_html`：保留工作邮件依赖的表格、行内样式和旧式排版属性。它在无脚本的沙箱框架里显示，
//!   CSP 禁止一切网络请求（除非用户允许这封邮件加载远程图片），所以 CSS 不能加载或执行任何东西。
//!
//! 两级共用同一套删除规则：脚本、标题、模板、内嵌框架等元素连同内容一起删除（只删标签会把脚本源码当正文显示）。

use ammonia::{Builder, UrlRelative};
use regex::Regex;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// cid → (类型, 内容)：邮件里可以按 `cid:` 显示的图片。
pub type CidResources = HashMap<String, (String, Vec<u8>)>;

const TAGS: [&str; 27] = [
    "p",
    "br",
    "div",
    "span",
    "b",
    "strong",
    "i",
    "em",
    "u",
    "s",
    "blockquote",
    "pre",
    "code",
    "ul",
    "ol",
    "li",
    "table",
    "thead",
    "tbody",
    "tr",
    "td",
    "th",
    "hr",
    "h1",
    "h2",
    "h3",
    "h4",
];
const LINK_TAGS: [&str; 2] = ["a", "img"];
const RICH_EXTRA_TAGS: [&str; 39] = [
    "font",
    "center",
    "small",
    "big",
    "sub",
    "sup",
    "h5",
    "h6",
    "tfoot",
    "caption",
    "col",
    "colgroup",
    "dl",
    "dt",
    "dd",
    "address",
    "cite",
    "q",
    "abbr",
    "mark",
    "del",
    "ins",
    "strike",
    "tt",
    "kbd",
    "samp",
    "var",
    "figure",
    "figcaption",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "style",
    "a",
    "img",
];
const RICH_ATTRS: [&str; 17] = [
    "align",
    "valign",
    "width",
    "height",
    "bgcolor",
    "color",
    "face",
    "size",
    "border",
    "cellpadding",
    "cellspacing",
    "dir",
    "lang",
    "start",
    "type",
    "span",
    "nowrap",
];
/// 连同内容一起删除的元素。
/// svg/math 另有命名空间里的 style 等，整块不显示，免得依赖清洗器对外来命名空间的处理。
const DROP_WITH_CONTENT: [&str; 12] = [
    "script", "title", "template", "iframe", "object", "embed", "applet", "frameset", "noembed", "noscript", "svg",
    "math",
];
/// 规范化后的 CSS 里出现即删。image-set()/image() 可以不写 url( 直接带地址。
const CSS_BLOCK: [&str; 10] = [
    "expression",
    "javascript:",
    "vbscript:",
    "behavior",
    "-moz-binding",
    "@import",
    "url(",
    "image-set(",
    "image(",
    "src(",
];

/// `<cid>`、百分号编码的 cid 统一成裸值。
pub fn normalize_cid(value: &str) -> String {
    percent_encoding::percent_decode_str(value).decode_utf8_lossy().trim().trim_matches(['<', '>']).to_owned()
}

fn web_link(value: &str) -> bool {
    url::Url::parse(value)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
}

fn span_ok(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u32>().is_ok_and(|n| (1..=100).contains(&n))
}

/// CSS 规范化后再匹配被禁的词：统一换行、解码十六进制和字符转义（`\75rl`、`\75\r\nrl` 都是 url）并转小写。
/// `strip_comments` 另外去掉 `/*…*/`（注释能把 `u/**/rl(` 拆开）；但字符串里的 `/*` 不是注释，
/// 所以两种结果都要查。宁可误删一条声明，也不放过能拼出外部加载的写法。
fn normalized_css_with(css: &str, strip_comments: bool) -> String {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)/\*.*?(\*/|$)"));
    static HEX: LazyLock<Regex> = LazyLock::new(|| re(r"\\([0-9a-fA-F]{1,6})[ \t\n]?"));
    static CHAR: LazyLock<Regex> = LazyLock::new(|| re(r"\\(\n|.)"));
    let lines = css.replace("\r\n", "\n").replace(['\r', '\x0c'], "\n");
    let uncommented = if strip_comments { COMMENT.replace_all(&lines, "") } else { lines.as_str().into() };
    let hex = HEX.replace_all(&uncommented, |c: &regex::Captures<'_>| {
        u32::from_str_radix(&c[1], 16).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
    });
    CHAR.replace_all(&hex, |c: &regex::Captures<'_>| if &c[1] == "\n" { String::new() } else { c[1].to_owned() })
        .to_lowercase()
}

fn unsafe_css(css: &str) -> bool {
    [false, true].into_iter().any(|strip| {
        let normalized = normalized_css_with(css, strip);
        CSS_BLOCK.iter().any(|t| normalized.contains(t))
    })
}

fn fixed_position(css: &str) -> bool {
    [false, true].into_iter().any(|strip| {
        normalized_css_with(css, strip).split(';').any(|declaration| {
            declaration.split_once(':').is_some_and(|(p, v)| p.trim() == "position" && v.contains("fixed"))
        })
    })
}

/// 逐条声明删去危险的和 `position:fixed`，只删整条、不在字符串中间挖字（挖字会把残片拼成新词）。
/// 结果再整体复查一遍，仍可疑就整段清空。
fn clean_style_attribute(style: &str) -> String {
    let kept = style.split(';').filter(|d| !unsafe_css(d) && !fixed_position(d)).collect::<Vec<_>>().join(";");
    if unsafe_css(&kept) || fixed_position(&kept) { String::new() } else { kept }
}

fn clean_style_block(css: &str) -> String {
    let kept = css.split('}').filter(|rule| !unsafe_css(rule)).collect::<Vec<_>>().join("}");
    if unsafe_css(&kept) || kept.to_ascii_lowercase().contains("</style") { String::new() } else { kept }
}

/// `<style>` 的内容只在 DOM 里改：把清洗结果重新按 HTML5 解析，只替换 style 元素的文字，再序列化。
/// 不能对序列化后的 HTML 用正则：属性值里的 `<style>` 字样会被当成元素，拼出活的标签。
fn clean_style_elements(html: &str) -> String {
    use html5ever::tendril::TendrilSink;
    use html5ever::{QualName, local_name, ns};
    use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};
    if !html.contains("<style") {
        return html.to_owned();
    }
    let dom = html5ever::parse_fragment(
        RcDom::default(),
        html5ever::ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    )
    .one(html);
    let mut stack: Vec<Handle> = vec![dom.document.clone()];
    while let Some(node) = stack.pop() {
        let is_style = matches!(&node.data, NodeData::Element { name, .. } if name.local == local_name!("style"));
        for child in node.children.borrow().iter() {
            match &child.data {
                NodeData::Text { contents } if is_style => {
                    let cleaned = clean_style_block(&contents.borrow());
                    *contents.borrow_mut() = cleaned.into();
                }
                _ => stack.push(child.clone()),
            }
        }
    }
    // 片段解析的结果挂在 document 下的 html 元素里，与 ammonia 自己的序列化方式一致。
    let Some(root) = dom.document.children.borrow().first().cloned() else { return String::new() };
    let mut out = Vec::new();
    let handle: SerializableHandle = root.into();
    if html5ever::serialize(&mut out, &handle, html5ever::serialize::SerializeOpts::default()).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

/// 标签最多嵌套多少层（和 Chromium 的上限一样）。HTML5 解析对层数是平方级的，几万层要算好几分钟。
const MAX_TAG_DEPTH: usize = 512;

/// 嵌套超过上限时，去掉更深处的标签，文字都留着。结果一律还要经过清洗，所以这里只管快，不管安全。
pub(crate) fn limit_depth(source: &str) -> Cow<'_, str> {
    // 不会自己套自己的（解析器自动收尾）和没有结束标签的，都不算层数。
    const FLAT: [&str; 23] = [
        "p", "li", "td", "th", "tr", "dt", "dd", "option", "tbody", "thead", "tfoot", "br", "hr", "img", "input",
        "meta", "link", "col", "area", "base", "wbr", "source", "embed",
    ];
    // SVG 里自己结束的图形不算层数。别处的 `<x/>` 在 HTML 里照样是开始标签，要算。
    const SHAPES: [&str; 10] =
        ["path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "use", "stop", "image"];
    const SVG: [&str; 9] =
        ["svg", "g", "defs", "lineargradient", "radialgradient", "clippath", "mask", "symbol", "text"];
    let bytes = source.as_bytes();
    let (mut depth, mut at, mut in_svg) = (0usize, 0usize, false);
    let mut cut: Option<(String, usize)> = None; // 已经写好的部分，和原文里下一段的开头。
    while let Some(open) = source[at..].find('<').map(|i| at + i) {
        if source[open..].starts_with("<!--") {
            at = source[open..].find("-->").map_or(source.len(), |i| open + i + 3);
            continue;
        }
        let closing = bytes.get(open + 1) == Some(&b'/');
        let start = open + 1 + usize::from(closing);
        let name_len = bytes[start..].iter().take_while(|b| b.is_ascii_alphanumeric()).count();
        if !bytes.get(start).is_some_and(u8::is_ascii_alphabetic) {
            at = open + 1;
            continue;
        }
        let name = source[start..start + name_len].to_ascii_lowercase();
        // 后面再没有 `>`，也就再没有完整的标签：剩下的原样留着。
        let Some(end) = source[start..].find('>').map(|i| start + i + 1) else { break };
        at = end;
        if !closing && matches!(name.as_str(), "script" | "style") {
            // 里面的 `<` 不是标签；整段（连结束标签）一起留或一起去，不能只剩开头，那会吞掉后面的正文。
            let mut rest = end;
            at = loop {
                let Some(i) = source[rest..].find("</").map(|i| rest + i) else { break source.len() };
                if bytes[i + 2..].get(..name.len()).is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes())) {
                    break source[i..].find('>').map_or(source.len(), |n| i + n + 1);
                }
                rest = i + 2;
            };
            if depth > MAX_TAG_DEPTH {
                let (out, from) = cut.get_or_insert_with(|| (String::with_capacity(source.len()), 0));
                out.push_str(&source[*from..open]);
                *from = at;
            }
            continue;
        }
        let shape = in_svg && SHAPES.contains(&name.as_str());
        in_svg = shape || (SVG.contains(&name.as_str()) && (in_svg || name == "svg") && !(closing && name == "svg"));
        let flat = FLAT.contains(&name.as_str()) || (shape && !closing && source[..end].ends_with("/>"));
        let deep = depth > MAX_TAG_DEPTH;
        if closing {
            depth = depth.saturating_sub(usize::from(!flat));
        } else if !flat {
            depth += 1;
        }
        if deep || depth > MAX_TAG_DEPTH {
            let (out, from) = cut.get_or_insert_with(|| (String::with_capacity(source.len()), 0));
            out.push_str(&source[*from..open]);
            *from = end;
        }
    }
    match cut {
        None => Cow::Borrowed(source),
        Some((mut out, from)) => {
            out.push_str(&source[from..]);
            Cow::Owned(out)
        }
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

fn builder<'a>(
    tags: HashSet<&'a str>,
    drop: HashSet<&'a str>,
    generic: HashSet<&'a str>,
    schemes: HashSet<&'a str>,
) -> Builder<'a> {
    let mut b = Builder::default();
    b.tags(tags)
        .clean_content_tags(drop)
        .generic_attributes(generic)
        .tag_attributes(HashMap::from([
            ("a", HashSet::from(["href"])),
            ("img", HashSet::from(["src"])),
            ("td", HashSet::from(["colspan", "rowspan"])),
            ("th", HashSet::from(["colspan", "rowspan"])),
        ]))
        .url_schemes(schemes)
        .url_relative(UrlRelative::Deny)
        .link_rel(None)
        .strip_comments(true);
    b
}

/// 保守清洗：只有 http(s) 链接；图片只能是本邮件里的 cid 图片。
pub fn sanitize_html(source: &str, cid_resources: &CidResources) -> String {
    let cids: HashSet<String> = cid_resources.keys().cloned().collect();
    // 保守级不显示样式：style 连内容一起删，免得 CSS 源码成了正文。
    let mut b = builder(
        TAGS.into_iter().chain(LINK_TAGS).collect(),
        DROP_WITH_CONTENT.into_iter().chain(["style"]).collect(),
        HashSet::from(["title", "alt"]),
        HashSet::from(["http", "https", "cid"]),
    );
    b.attribute_filter(move |tag, name, value| {
        let keep = match (tag, name) {
            (_, "title" | "alt") => true,
            ("a", "href") => web_link(value),
            ("img", "src") => {
                value.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("cid:"))
                    && cids.contains(&normalize_cid(&value[4..]))
            }
            ("td" | "th", "colspan" | "rowspan") => span_ok(value),
            _ => false,
        };
        keep.then_some(Cow::Borrowed(value))
    });
    b.clean(&limit_depth(source)).to_string()
}

/// 富文本清洗。`data_images` 另外保留 `<img src="data:image/...;base64,...">`（HTML 附件这样带图片；邮件正文用 cid）。
pub fn sanitize_rich_html(source: &str, cid_resources: &CidResources, data_images: bool) -> String {
    static DATA_IMAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^data:image/(png|jpeg|gif|webp|bmp);base64,[A-Za-z0-9+/=\s]*$")
            .unwrap_or_else(|e| panic!("{e}"))
    });
    let cids: HashSet<String> = cid_resources.keys().cloned().collect();
    let mut schemes = HashSet::from(["http", "https", "cid", "mailto"]);
    if data_images {
        schemes.insert("data");
    }
    let mut generic: HashSet<&str> = HashSet::from(["title", "alt", "style", "class"]);
    generic.extend(RICH_ATTRS);
    let mut b = builder(
        TAGS.into_iter().chain(RICH_EXTRA_TAGS).collect(),
        DROP_WITH_CONTENT.into_iter().collect(),
        generic,
        schemes,
    );
    b.attribute_filter(move |tag, name, value| match (tag, name) {
        ("style", _) => None, // <style> 不带属性（title 里的 `>` 会骗过按标签切分的处理）。
        (_, "style") => Some(Cow::Owned(clean_style_attribute(value))),
        (_, n) if ["title", "alt", "class"].contains(&n) || RICH_ATTRS.contains(&n) => Some(Cow::Borrowed(value)),
        ("a", "href") => (web_link(value) || value.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")))
            .then_some(Cow::Borrowed(value)),
        ("img", "src") => {
            let v = value.trim();
            let low = v.to_ascii_lowercase();
            let keep = if low.starts_with("cid:") {
                cids.contains(&normalize_cid(&v[4..]))
            } else {
                (data_images && DATA_IMAGE.is_match(v)) || low.starts_with("https://") || low.starts_with("http://")
            };
            keep.then_some(Cow::Borrowed(value))
        }
        ("td" | "th", "colspan" | "rowspan") => span_ok(value).then_some(Cow::Borrowed(value)),
        _ => None,
    });
    clean_style_elements(&b.clean(&limit_depth(source)).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cids() -> CidResources {
        HashMap::from([("logo@x".to_owned(), ("image/png".to_owned(), vec![1]))])
    }

    #[test]
    fn safe_level_keeps_only_the_subset() {
        let html = r#"<div onclick="x()"><p style="color:red">Hi <a href="https://e.com/a" target="_blank">link</a>
            <a href="javascript:alert(1)">bad</a><img src="cid:%3Clogo@x%3E"><img src="https://t.com/p.gif">
            <script>alert(1)</script><table><tr><td colspan="2" rowspan="999">c</td></tr></table><!-- note --></p></div>"#;
        let out = sanitize_html(html, &cids());
        assert!(out.contains(r#"<a href="https://e.com/a">link</a>"#), "{out}");
        assert!(out.contains(r#"<img src="cid:%3Clogo@x%3E">"#), "{out}");
        assert!(out.contains(r#"<td colspan="2">"#), "{out}");
        for bad in ["onclick", "style", "javascript", "t.com", "alert", "note", "target", "rel="] {
            assert!(!out.contains(bad), "{bad} in {out}");
        }
        assert!(out.contains(">bad</a>") || out.contains("bad"), "link text kept");
    }

    #[test]
    fn rich_level_keeps_layout_and_scrubs_css() {
        let html = r#"<title>T</title><style>p{color:red} .x{background:url(http://e/x)} a{b:c}</style>
            <font color="red" face="Arial">f</font><p style="color:blue;background:url(x);position:fixed">s</p>
            <p style="width:\75rl(x)">escaped</p><a href="mailto:a@b.c">m</a><img src="https://e.com/i.png">
            <img src="data:image/png;base64,AAAA"><iframe src="https://e.com">frame text</iframe>"#;
        let out = sanitize_rich_html(html, &CidResources::new(), false);
        assert!(out.contains(r#"<font color="red" face="Arial">"#), "{out}");
        assert!(out.contains("p{color:red}") && out.contains("a{b:c}") && !out.contains("url(http"), "{out}");
        assert!(out.contains(r#"style="color:blue""#), "{out}");
        assert!(!out.contains("\\75rl"), "{out}");
        assert!(out.contains(r#"href="mailto:a@b.c""#) && out.contains(r#"src="https://e.com/i.png""#), "{out}");
        assert!(!out.contains("data:image") && !out.contains("frame text") && !out.contains(">T<"), "{out}");
        let with_data = sanitize_rich_html(r#"<img src="data:image/png;base64,AAAA">"#, &CidResources::new(), true);
        assert!(with_data.contains("data:image/png"), "{with_data}");
    }

    #[test]
    fn review_bypasses_are_closed() {
        let none = CidResources::new();
        let attr_trick = r#"<p title="<style>url(x)">hi</p><style></style><p class="><script>alert(1)</script><img src=x onerror=alert(1)>">x</p>"#;
        let style_title =
            r#"<style title=">">a{background:url(x)}</style><p class="></style><img src=x onerror=alert(1)>">hi</p>"#;
        for html in [attr_trick, style_title] {
            let out = sanitize_rich_html(html, &none, false);
            assert!(!out.contains("<script") && !out.contains("<img") && !out.contains("{background:url"), "{out}");
        }
        for style in [
            "background:urposition:fixedl(https://evil.com/leak)",
            "background-image:image-set('https://evil.com/t.png' 1x)",
            "background:\\75\r\nrl(https://evil.com/t)",
            "background:u/**/rl(https://evil.com/t)",
            "background:u\\rl(https://evil.com/t)",
            "content:'/*' url(https://evil.com/leak)",
            "--x:red;background:var(--x,'/*') url(https://evil.com/leak)",
            "color:red;/*;*/position:fixed",
        ] {
            let out = sanitize_rich_html(&format!(r#"<div style="{style}">hi</div>"#), &none, false);
            // 第一种写法不再被挖字拼成 url(，留下的是无效值，不加载任何东西。
            assert!(
                !out.contains("url(https") && !out.contains("image-set") && !out.contains("rl(https"),
                "{style} -> {out}"
            );
        }
        let out =
            sanitize_rich_html("<style>a{color:red}</style><p style=\"color:red;position: FIXED\">x</p>", &none, false);
        assert!(out.contains("<style>a{color:red}</style>") && out.contains(r#"style="color:red""#), "{out}");
        assert!(!sanitize_html("<style>p{color:red}</style>hi", &none).contains("color"));
        let block =
            sanitize_rich_html(r#"<style>body{--a:"/*";background:url(https://evil.com/leak)}</style>"#, &none, false);
        assert!(!block.contains("evil.com"), "{block}");
        let fixed = sanitize_rich_html(r#"<p style="color:red;/*;*/position:fixed">x</p>"#, &none, false);
        assert!(!fixed.contains("fixed"), "{fixed}");
    }

    #[test]
    fn cid_normalization() {
        assert_eq!(normalize_cid(" <a%40b> "), "a@b");
        assert!(unsafe_css("x:EXPRESSION(1)") && unsafe_css("b:\\75 rl(x)") && !unsafe_css("color:red"));
    }

    #[test]
    fn very_deep_html_is_flattened_quickly() {
        let normal = "<div><p>a<p>b<br><table><tr><td>c</table><!-- <div> --><style>a<b{}</style></div>".repeat(2000);
        assert!(matches!(limit_depth(&normal), Cow::Borrowed(_)));
        let deep = format!("{}文字{}后面<b>粗</b>", "<div>".repeat(60_000), "</div>".repeat(60_000));
        let started = std::time::Instant::now();
        let clean = sanitize_rich_html(&deep, &CidResources::default(), false);
        assert!(started.elapsed().as_secs() < 5);
        assert_eq!(clean.matches("<div>").count(), MAX_TAG_DEPTH);
        assert!(clean.contains("文字") && clean.ends_with("后面<b>粗</b>"));
        assert_eq!(crate::text::html_to_text(&deep).replace('\n', ""), "文字后面粗");
        // 深处的样式整段去掉，后面的正文还在；没写完的标签不吞掉剩下的字。
        let (open, close) = ("<div>".repeat(600), "</div>".repeat(600));
        let styled = format!("{open}<style>p{{color:red}}</style>你好{close}再见");
        assert_eq!(crate::text::html_to_text(&styled).replace('\n', ""), "你好再见");
        assert!(limit_depth(&format!("{open}keep <foo important")).ends_with("keep <foo important"));
        // SVG 图形不算层数；普通的自结束标签算。
        let svg = format!("<svg><g>{}</g></svg><style>a{{}}</style><b>x</b>", "<path d='M0'/>".repeat(2000));
        assert!(matches!(limit_depth(&svg), Cow::Borrowed(_)));
        assert!(matches!(limit_depth(&"<div/>".repeat(2000)), Cow::Owned(_)));
        assert!(matches!(limit_depth(&format!("<svg><p>{}", "<path/>".repeat(2000))), Cow::Owned(_)));
        assert_eq!(limit_depth("a < b <3 </").as_ref(), "a < b <3 </");
    }
}
