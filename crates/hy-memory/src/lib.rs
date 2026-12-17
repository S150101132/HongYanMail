//! 工作记忆（替代原系统 `memory/`）：「关于我」、工作事实、资料库，以及它们的加密库。
//!
//! 纯规则与存储，不调 AI、不读邮箱：AI 的提议由应用层交进来，这里只校验、合并、等用户确认。

pub mod facts;
pub mod notes;
pub mod profile;
pub mod store;

/// 把空白压成一个空格并去掉首尾（原系统 `re.sub(r'\s+', ' ', v).strip()`）。
pub(crate) fn clean_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
