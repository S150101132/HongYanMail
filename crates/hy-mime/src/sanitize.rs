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
const RICH_ATTRS: [&str; 16] = [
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
];
/// 连同内容一起删除的元素。
const DROP_WITH_CONTENT: [&str; 10] =
    ["script", "title", "template", "iframe", "object", "embed", "applet", "frameset", "noembed", "noscript"];
const CSS_BLOCK: [&str; 7] = ["expression", "javascript:", "vbscript:", "behavior", "-moz-binding", "@import", "url("];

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

/// CSS 转义（`\75rl`）可以拼出被禁的词，先解码再匹配。
fn unsafe_css(css: &str) -> bool {
    static ESCAPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\([0-9a-fA-F]{1,6})\s?").unwrap_or_else(|e| panic!("{e}")));
    let decoded = ESCAPE.replace_all(css, |c: &regex::Captures<'_>| {
        u32::from_str_radix(&c[1], 16).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
    });
    let lowered = decoded.to_lowercase().replace('\\', "");
    CSS_BLOCK.iter().any(|t| lowered.contains(t))
}

fn clean_style_attribute(style: &str) -> String {
    let style = if unsafe_css(style) {
        style.split(';').filter(|d| !unsafe_css(d)).collect::<Vec<_>>().join(";")
    } else {
        style.to_owned()
    };
    style.replace("position:fixed", "").replace("position: fixed", "")
}

fn clean_style_blocks(html: &str) -> String {
    static BLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)(<style[^>]*>)(.*?)(</style>)").unwrap_or_else(|e| panic!("{e}")));
    BLOCK
        .replace_all(html, |c: &regex::Captures<'_>| {
            let body = &c[2];
            let body = if unsafe_css(body) {
                body.split('}').filter(|r| !unsafe_css(r)).collect::<Vec<_>>().join("}")
            } else {
                body.to_owned()
            };
            format!("{}{body}{}", &c[1], &c[3])
        })
        .into_owned()
}

fn builder<'a>(tags: HashSet<&'a str>, generic: HashSet<&'a str>, schemes: HashSet<&'a str>) -> Builder<'a> {
    let mut b = Builder::default();
    b.tags(tags)
        .clean_content_tags(DROP_WITH_CONTENT.into_iter().collect())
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
    let mut b = builder(
        TAGS.into_iter().chain(LINK_TAGS).collect(),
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
    b.clean(source).to_string()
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
    let mut b = builder(TAGS.into_iter().chain(RICH_EXTRA_TAGS).collect(), generic, schemes);
    b.attribute_filter(move |tag, name, value| match (tag, name) {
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
    clean_style_blocks(&b.clean(source).to_string())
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
        assert!(out.contains(r#"style="color:blue;""#), "{out}");
        assert!(!out.contains("\\75rl"), "{out}");
        assert!(out.contains(r#"href="mailto:a@b.c""#) && out.contains(r#"src="https://e.com/i.png""#), "{out}");
        assert!(!out.contains("data:image") && !out.contains("frame text") && !out.contains(">T<"), "{out}");
        let with_data = sanitize_rich_html(r#"<img src="data:image/png;base64,AAAA">"#, &CidResources::new(), true);
        assert!(with_data.contains("data:image/png"), "{with_data}");
    }

    #[test]
    fn cid_normalization() {
        assert_eq!(normalize_cid(" <a%40b> "), "a@b");
        assert!(unsafe_css("x:EXPRESSION(1)") && unsafe_css("b:\\75 rl(x)") && !unsafe_css("color:red"));
    }
}
