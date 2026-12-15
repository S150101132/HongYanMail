//! 文件夹名和标签名的唯一规则（webmail 的 trimName）：去首尾空白后 1 至 24 个宽度单位
//! （ASCII 算 1，其他字符算 2），不含 `% ' " \ / : * ? < > | = , ^` 和控制字符。
//! 原系统在文件夹、标签、页面三处各写一份。

/// 名称不允许包含的字符。
pub const FORBIDDEN: &str = "%'\"\\/:*?<>|=,^";
/// 最大宽度。
pub const MAX_WIDTH: usize = 24;

/// 显示宽度：ASCII 算 1，其他算 2。
pub fn width(name: &str) -> usize {
    name.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// 合法时返回去掉首尾空白的名称。调用方按场景映射到 `INVALID_FOLDER_NAME` 或 `INVALID_TAG`。
pub fn clean(name: &str) -> Option<String> {
    let name = name.trim();
    let ok =
        !name.is_empty() && width(name) <= MAX_WIDTH && !name.chars().any(|c| FORBIDDEN.contains(c) || (c as u32) < 32);
    ok.then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        assert_eq!(clean("  项目资料 "), Some("项目资料".to_owned()));
        assert_eq!(clean(&"中".repeat(12)), Some("中".repeat(12)));
        assert_eq!(clean(&"中".repeat(13)), None);
        assert_eq!(clean(&"a".repeat(24)).map(|s| s.len()), Some(24));
        assert_eq!(clean("a/b"), None);
        assert_eq!(clean("tab\there"), None);
        assert_eq!(clean("   "), None);
    }
}
