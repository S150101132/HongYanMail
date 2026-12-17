//! 纯文本整理：统一换行、去掉不换行空格和零宽空格、压缩空白、最多保留一个空行。

use regex::Regex;
use std::sync::LazyLock;

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t\x0c\x0b]+").unwrap_or_else(|e| panic!("{e}")));
static AROUND_NEWLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" *\n *").unwrap_or_else(|e| panic!("{e}")));
static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap_or_else(|e| panic!("{e}")));

pub fn tidy(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\u{a0}', " ").replace('\u{200b}', "");
    let text = SPACES.replace_all(&text, " ");
    let text = AROUND_NEWLINE.replace_all(&text, "\n");
    BLANK_LINES.replace_all(&text, "\n\n").trim().to_owned()
}

/// 连续空白合成一个空格，去掉首尾，最多 `limit` 个字符。
pub fn squash(text: &str, limit: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidies() {
        assert_eq!(tidy("a\r\n\r\n\r\n\r\nb\u{a0} \t c \n d\u{200b}"), "a\n\nb c\nd");
        assert_eq!(squash("  a \n b  c ", 3), "a b");
    }
}
