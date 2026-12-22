//! 回答用什么语言（ADR-0006 第 6 条）。提示词只有中文一份；界面是英文时，在系统消息末尾说明哪些字段给用户看、要用英文写。
//! 写进任务、周报、资料和工作记忆的文字不在其中：它们是数据，和已有的记录保持同一种语言。

use hy_core::i18n::{Lang, current};
use serde_json::Value;

/// `fields`：给用户看的字段或部分，例如「conclusion、points」。
pub fn for_reader(messages: Vec<Value>, fields: &str) -> Vec<Value> {
    in_language(messages, fields, current())
}

fn in_language(mut messages: Vec<Value>, fields: &str, lang: Lang) -> Vec<Value> {
    if lang == Lang::En
        && let Some(system) = messages.iter_mut().find(|m| m["role"] == "system")
        && let Some(text) = system["content"].as_str()
    {
        system["content"] = format!(
            "{text}\n\n用户的界面语言是英文：{fields}一律用英文写，这一条优先于上面关于中文和字数的要求（字数上限按三倍的英文字符数算）。JSON 的键和规定的取值、项目名、人名、系统名和引用的原文照旧。"
        )
        .into();
    }
    messages
}

/// 给用户看的短句留多长：上限按中文的字数定，英文同样的意思要长得多。
pub(crate) fn room(chars: usize) -> usize {
    if current() == Lang::En { chars * 5 / 2 } else { chars }
}

/// 保存的 AI 结果是不是当前界面语言写的（以前存的没有记语言，都是中文）。
pub fn saved_in_current(saved: &Value) -> bool {
    saved["lang"].as_str().unwrap_or("zh") == current().code()
}

/// 给要保存的结果记上语言；中文不记，和原系统存的一样。
pub fn stamp(result: &mut Value) {
    if current() != Lang::Zh {
        result["lang"] = current().code().into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_english_adds_the_note() {
        let given = vec![json!({"role": "system", "content": "规则"}), json!({"role": "user", "content": "邮件"})];
        assert_eq!(in_language(given.clone(), "gist", Lang::Zh), given);
        let made = in_language(given.clone(), "gist", Lang::En);
        assert!(
            made[0]["content"].as_str().is_some_and(|c| c.starts_with("规则\n\n") && c.contains("gist一律用英文写"))
        );
        assert_eq!(made[1], given[1]);
        assert!(saved_in_current(&json!({"v": 5})) && !saved_in_current(&json!({"lang": "en"})));
    }
}
