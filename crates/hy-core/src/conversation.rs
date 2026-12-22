//! 会话：去掉「回复 / 转发」前缀后主题相同的一组邮件，不含已删除、垃圾邮件和草稿（K2）。
//!
//! 唯一判断哪些邮件属于同一会话的地方：列表的会话视图、会话计数、关联任务和在等别人都用它。
//! 页面按同一规则分组（`app.js` 的 `threadKey`，由契约测试保持一致）。

use regex::Regex;
use std::sync::LazyLock;

/// 会话不跨入的文件夹角色。
pub const THREAD_SKIP: &[&str] = &["trash", "spam", "virus", "drafts"];
/// 主题少于这么多个字符时自成一个会话：「OK」「请假」这类主题会把无关邮件归到一起。
pub const THREAD_MIN: usize = 6;

/// 和 `app.js` 的 `SUBJECT_PREFIX` 一字不差（契约测试比较两处）。
const PREFIX: &str = r"^\s*(?:re|fwd?|fw|回复|转发|答复)\s*(?:\[\d+\])?\s*[:：]\s*";
static SUBJECT_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i){PREFIX}")).expect("static regex"));

/// 反复去掉回复/转发前缀后的主题。
pub fn thread_subject(subject: &str) -> String {
    let mut text = subject.trim().to_owned();
    loop {
        let next = SUBJECT_PREFIX.replace(&text, "").trim().to_owned();
        if next == text {
            return text;
        }
        text = next;
    }
}

/// 归一化的主题：去前缀、合并空白、小写。
pub fn thread_key(subject: &str) -> String {
    thread_subject(subject).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 主题所属会话的键；太短无法判断时为空串，即这封邮件自成一个会话。
pub fn conversation_key(subject: &str) -> String {
    let key = thread_key(subject);
    if key.chars().count() >= THREAD_MIN { key } else { String::new() }
}

/// 文件夹角色是否在会话范围之外。
pub fn is_skipped_role(role: Option<&str>) -> bool {
    role.is_some_and(|r| THREAD_SKIP.contains(&r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_are_stripped_repeatedly() {
        assert_eq!(thread_subject("Re: 回复：FW: 项目 周报"), "项目 周报");
        assert_eq!(thread_subject("RE[2]: Hello"), "Hello");
        assert_eq!(thread_key("  Re:  Weekly   REPORT  "), "weekly report");
    }

    #[test]
    fn short_subject_is_its_own_conversation() {
        assert_eq!(conversation_key("Re: OK"), "");
        assert_eq!(conversation_key("回复: 请假"), "");
        assert_eq!(conversation_key("Re: 网络割接"), "");
        assert_eq!(conversation_key("Re: 网络割接方案"), "网络割接方案");
        assert_eq!(conversation_key("Re: 网络割接方案评审"), "网络割接方案评审");
        assert_eq!(conversation_key("Fwd: Budget plan"), "budget plan");
    }

    /// 页面分组和这里不一致时，会话计数和展开的内容就对不上。
    #[test]
    fn page_groups_by_the_same_rule() {
        let page =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/app.js")).expect("web/app.js");
        assert!(
            page.contains(&format!("const SUBJECT_PREFIX = /{PREFIX}/i;")),
            "app.js SUBJECT_PREFIX 要和 PREFIX 相同"
        );
        assert!(
            page.contains(&format!("[...s].length >= {THREAD_MIN} ? s : ''")),
            "app.js threadKey 的最短长度要和 THREAD_MIN 相同"
        );
    }

    #[test]
    fn skipped_roles() {
        assert!(is_skipped_role(Some("trash")));
        assert!(!is_skipped_role(Some("inbox")));
        assert!(!is_skipped_role(None));
    }
}
