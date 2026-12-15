//! HTML → 纯文本：块级元素换行，表格单元格之间用制表符。

use ammonia::Builder;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// 先用同一个 HTML5 解析器把输入化成只剩结构标签的规范 HTML，再按标签顺序取文字。
/// 脚本、样式等元素的内容不算正文。
static STRUCTURE: LazyLock<Builder<'static>> = LazyLock::new(|| {
    let mut b = Builder::empty();
    b.tags(HashSet::from(["p", "div", "br", "tr", "td", "th", "li", "blockquote", "table", "tbody", "thead"]))
        .clean_content_tags(HashSet::from(["script", "style", "title", "template", "head", "noscript"]))
        .strip_comments(true);
    b
});

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(/?)([a-z]+)>|[^<]+").unwrap_or_else(|e| panic!("{e}")));

fn unescape(text: &str) -> String {
    // 序列化器只会产生这几个实体。
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

pub fn html_to_text(source: &str) -> String {
    let canonical = STRUCTURE.clean(source).to_string();
    let mut chunks: Vec<String> = Vec::new();
    let mut cells: Vec<usize> = Vec::new(); // 每个打开的表格行里已开始的单元格数。
    let mut cell_start: Option<usize> = None; // 当前单元格文字从哪个 chunk 开始。
    for token in TOKEN.captures_iter(&canonical) {
        let Some(tag) = token.get(2).map(|m| m.as_str()) else {
            chunks.push(unescape(&token[0]));
            continue;
        };
        if token.get(1).is_some_and(|m| !m.as_str().is_empty()) {
            if tag == "tr" && cells.pop().is_some() {
                cell_start = None;
            }
            continue;
        }
        if tag == "tr" {
            cells.push(0);
            cell_start = None;
        }
        if matches!(tag, "td" | "th")
            && let Some(count) = cells.last_mut()
        {
            if *count > 0 {
                chunks.push("\t".into());
            }
            *count += 1;
            cell_start = Some(chunks.len());
        }
        // 单元格里第一个块不换行。
        let leading_block_in_cell =
            matches!(tag, "p" | "div") && cell_start.is_some_and(|s| chunks[s..].concat().trim().is_empty());
        if matches!(tag, "p" | "div" | "br" | "tr" | "li" | "blockquote") && !leading_block_in_cell {
            chunks.push("\n".into());
        }
    }
    chunks.concat().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_cells_and_entities() {
        assert_eq!(html_to_text("<p>a</p><p>b &amp; c</p>"), "a\nb & c");
        assert_eq!(
            html_to_text("<table><tr><td><p>x</p></td><td>y</td></tr><tr><td>1</td><td>2</td></tr></table>"),
            "x\ty\n1\t2"
        );
        assert_eq!(html_to_text("<div>t<br>u</div><script>var x=1</script><style>p{}</style>"), "t\nu");
        assert_eq!(html_to_text("<ul><li>a</li><li>b</li></ul>"), "a\nb");
        assert_eq!(html_to_text("1 &lt; 2&nbsp;"), "1 < 2");
    }
}
