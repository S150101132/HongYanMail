//! 邮箱域名属于哪家公司（个人通讯录按公司分组）。只把域名交给 AI，不给地址和名字。
//! 答案来自模型自己的知识，可能什么也说不出：那样的域名按域名本身分组，用户可以改名。
//! 域名的取法和公共邮箱名单在 `hy-mail::contacts`。

use crate::json::object;
use crate::material::Marks;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const BATCH: usize = 60;
pub const COMPANY_TOKENS: u32 = 2500;
const COMPANY_CHARS: usize = 60;
const PROMPT: &str = include_str!("prompts/companies.txt");

pub fn build_messages(domains: &[String]) -> Vec<Value> {
    let marks = Marks::new();
    let list = marks.clean(&domains.join("\n"));
    vec![
        json!({"role": "system", "content": PROMPT.replace("{open}", &marks.open).replace("{close}", &marks.close)}),
        json!({"role": "user", "content": format!("{}\n{list}\n{}", marks.open, marks.close)}),
    ]
}

/// → {域名: 公司}；空字符串表示模型不知道（以后不再问）。答案漏掉的或坏掉的答案：仍是未知，不报错。
pub fn parse(content: &str, domains: &[String]) -> BTreeMap<String, String> {
    let Ok(value) = object(content) else { return BTreeMap::new() };
    value
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            let domain = item.get("domain").and_then(Value::as_str).filter(|d| domains.iter().any(|x| x == d))?;
            let company = item.get("company").and_then(Value::as_str)?;
            Some((domain.to_owned(), hy_core::text::squash(company, COMPANY_CHARS)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_asked_domains_count() {
        let asked = vec!["inspur.com".to_owned(), "x.cn".to_owned()];
        let found = parse(
            r#"{"items": [{"domain": "inspur.com", "company": " 浪潮  集团 "}, {"domain": "x.cn", "company": ""}, {"domain": "evil.com", "company": "y"}, {"domain": "x.cn", "company": 3}]}"#,
            &asked,
        );
        assert_eq!(found.get("inspur.com").map(String::as_str), Some("浪潮 集团"));
        assert_eq!(found.get("x.cn").map(String::as_str), Some(""));
        assert_eq!(found.len(), 2);
        assert!(parse("broken", &asked).is_empty());
        let m = build_messages(&asked);
        assert!(m[1]["content"].as_str().unwrap_or_default().contains("inspur.com\nx.cn"));
    }
}
