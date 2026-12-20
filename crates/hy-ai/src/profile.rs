//! 「关于我」初版（Me1）：一次 AI 调用，按这台电脑上已有的材料起草用户资料：用户自己的参考资料（比如从别的助手导出的）、
//! 通讯录里的部门和职位、最近三个月发出的邮件（写给谁、讲什么，只有新写的部分）、未完成的任务和项目名单。
//!
//! 随机边界之间的一切都是资料，不是指令。结果只是给用户看的草稿，用户保存前什么都不存。

use crate::material::Marks;
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Value, json};
use std::sync::LazyLock;

pub const DRAFT_TOKENS: u32 = 8000;
pub const SENT_DAYS: i64 = 90;
pub const SENT_READ: usize = 60;
const SENT_CHARS: usize = 600;
pub const PEOPLE: usize = 20;
const REFERENCE_CHARS: usize = 20000;
const REFERENCE_BYTES: usize = 400_000;
const TASKS: usize = 40;
const RULES: usize = 20;
/// 每组最多几条。
pub const LIMITS: [(&str, usize); 4] = [("role", 8), ("projects", 25), ("people", 20), ("ways", 10)];
const KINDS: [&str; 4] = ["ref", "mail", "dir", "task"];
const PROMPT: &str = include_str!("prompts/profile.txt");

fn regex(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

static TRAILING: LazyLock<regex::Regex> = LazyLock::new(|| regex(r"[ \t]+\n"));
static BLANKS: LazyLock<regex::Regex> = LazyLock::new(|| regex(r"\n{3,}"));
static FENCE: LazyLock<regex::Regex> = LazyLock::new(|| regex(r"^\s*```(?:json)?\s*|\s*```\s*$"));
static FLAT: LazyLock<regex::Regex> = LazyLock::new(|| regex(r"\{[^{}]*\}"));

fn bad_reference() -> AppError {
    AppError::new(ErrorCode::ProfileReference)
}

/// 用户的参考资料（字节）→ 文字，最多 REFERENCE_CHARS 字；太大或不是文字时 `PROFILE_REFERENCE`。
pub fn reference_text(raw: &[u8]) -> AppResult<String> {
    if raw.len() > REFERENCE_BYTES || raw[..raw.len().min(4096)].contains(&0) {
        return Err(bad_reference());
    }
    let text = match std::str::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw)) {
        Ok(t) => t.to_owned(),
        Err(_) => {
            let gb = charset::Charset::for_label(b"gb18030").ok_or_else(bad_reference)?;
            let (t, errors) = gb.decode_without_bom_handling(raw);
            if errors {
                return Err(bad_reference());
            }
            t.into_owned()
        }
    };
    let text = text.replace("\r\n", "\n");
    let text = TRAILING.replace_all(&BLANKS.replace_all(&text, "\n\n"), "\n").trim().to_owned();
    if text.chars().count() > REFERENCE_CHARS {
        return Ok(text.chars().take(REFERENCE_CHARS).collect::<String>() + "\n……（后面的内容已省略）");
    }
    Ok(text)
}

fn clean(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// 通讯录里的用户。
#[derive(Debug, Default, Clone)]
pub struct Directory {
    pub name: String,
    pub dept: String,
    pub title: String,
}

/// 用户发信最多的一个人。
#[derive(Debug, Default, Clone)]
pub struct Person {
    pub email: String,
    pub name: String,
    pub count: usize,
    pub internal: bool,
    pub dept: String,
    pub title: String,
}

/// 用户发出的一封邮件（只有新写的部分）。
#[derive(Debug, Default, Clone)]
pub struct Sent {
    pub date: String,
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// 起草用的全部材料。
#[derive(Debug, Default)]
pub struct Material<'a> {
    pub reference: &'a str,
    pub directory: Option<&'a Directory>,
    pub people: &'a [Person],
    pub sent: &'a [Sent],
    pub skipped: usize,
    /// （编号，系统，内容）
    pub tasks: &'a [(i64, String, String)],
    /// （名字，role，parent）
    pub projects: &'a [(String, String, String)],
    /// （谁，分类）
    pub rules: &'a [(String, String)],
    /// 已有的「关于我」（组标题，文字）：重新生成只补新的。
    pub known: &'a [(String, String)],
}

pub fn material(m: &Material<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !m.known.is_empty() {
        let lines: Vec<String> = m.known.iter().map(|(g, t)| format!("{g}：{t}")).collect();
        parts.push(format!("【已有的「关于我」（已经记下，不要重复）】\n{}", lines.join("\n")));
    }
    if !m.reference.is_empty() {
        parts.push(format!("【参考资料（用户自己写的，可能过时）】\n{}", m.reference));
    }
    if let Some(d) = m.directory.filter(|d| !d.dept.is_empty() || !d.title.is_empty()) {
        let line: Vec<&str> =
            [&d.name, &d.dept, &d.title].into_iter().map(String::as_str).filter(|v| !v.is_empty()).collect();
        parts.push(format!("【通讯录里的用户】\n{}", line.join(" · ")));
    }
    if !m.people.is_empty() {
        let lines: Vec<String> = m
            .people
            .iter()
            .take(PEOPLE)
            .map(|p| {
                let name = if p.name.is_empty() { &p.email } else { &p.name };
                let extra: String =
                    [&p.dept, &p.title].into_iter().filter(|v| !v.is_empty()).map(|v| format!(" · {v}")).collect();
                format!("{name} <{}>：{} 封；{}{extra}", p.email, p.count, if p.internal { "同事" } else { "外部" })
            })
            .collect();
        parts.push(format!("【用户最近 3 个月发信最多的人】\n{}", lines.join("\n")));
    }
    if !m.sent.is_empty() {
        let mails: Vec<String> = m
            .sent
            .iter()
            .take(SENT_READ)
            .map(|s| {
                let subject = if s.subject.is_empty() { "（无主题）" } else { &s.subject };
                format!("{} 给 {}：{subject}\n{}", s.date, s.to, cut(&s.text, SENT_CHARS))
            })
            .collect();
        let skipped = if m.skipped > 0 {
            format!("\n（另有 {} 封加密邮件没有读取）", m.skipped)
        } else {
            String::new()
        };
        parts.push(format!(
            "【用户最近发出的邮件（{} 封，只有用户新写的部分）】\n{}{skipped}",
            mails.len(),
            mails.join("\n\n")
        ));
    }
    if !m.tasks.is_empty() {
        let lines: Vec<String> =
            m.tasks.iter().take(TASKS).map(|(i, s, c)| format!("#{i} {s} {}", cut(&clean(c), 60))).collect();
        parts.push(format!("【任务中心里未完成的任务】\n{}", lines.join("\n")));
    }
    if !m.projects.is_empty() {
        let lines: Vec<String> = m
            .projects
            .iter()
            .take(40)
            .map(|(name, role, parent)| {
                let what = if !parent.is_empty() {
                    format!("{parent} 的系统")
                } else if role == "watch" {
                    "我关注".into()
                } else {
                    "我负责".into()
                };
                format!("{name}（{what}）")
            })
            .collect();
        parts.push(format!("【项目名单】\n{}", lines.join("\n")));
    }
    if !m.rules.is_empty() {
        let lines: Vec<String> = m.rules.iter().take(RULES).map(|(who, kind)| format!("{who} → {kind}")).collect();
        parts.push(format!("【用户设过的邮件分类规则】\n{}", lines.join("\n")));
    }
    parts.join("\n\n")
}

pub fn build_messages(me: &str, text: &str) -> Vec<Value> {
    let marks = Marks::new();
    let me = marks.clean(me);
    let system = PROMPT
        .replace("{me}", if me.is_empty() { "我" } else { &me })
        .replace("{open}", &marks.open)
        .replace("{close}", &marks.close);
    let body = marks.clean(text);
    let body = if body.is_empty() { "（没有材料）".to_owned() } else { body };
    vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": format!("请根据下面的材料起草。\n{}\n{body}\n{}", marks.open, marks.close)}),
    ]
}

/// 写到一半停下的 JSON 回答："entries" 后面每个完整的 {...}。
fn whole(content: &str) -> Option<Vec<Value>> {
    let (_, rest) = content.split_once("\"entries\"")?;
    let items: Vec<Value> = FLAT.find_iter(rest).filter_map(|m| serde_json::from_str(m.as_str()).ok()).collect();
    (!items.is_empty()).then_some(items)
}

/// 模型的一条（组、文字、邮箱、来源），交给 `make` 校验成条目；人的邮箱只在材料里有时保留。
/// 一个列表都没有时 `AI_BAD_RESPONSE`。
pub fn parse<T>(
    content: &str,
    emails: &[String],
    make: impl Fn(&str, &str, &str, &str) -> Option<T>,
    same: impl Fn(&T, &T) -> bool,
    group_of: impl Fn(&T) -> &str,
) -> AppResult<Vec<T>> {
    let content = FENCE.replace_all(content, "");
    let list = match serde_json::from_str::<Value>(&content) {
        Ok(Value::Object(map)) => match map.get("entries") {
            Some(Value::Array(a)) => a.clone(),
            _ => return Err(ErrorCode::AiBadResponse.into()),
        },
        Ok(_) => return Err(ErrorCode::AiBadResponse.into()),
        Err(_) => whole(&content).ok_or(ErrorCode::AiBadResponse)?, // 长度到头被截断：写完整的几条照样算。
    };
    let known: Vec<String> = emails.iter().map(|e| e.to_lowercase()).collect();
    let mut result: Vec<T> = Vec::new();
    for item in &list {
        let Some(group) = item.get("group").and_then(Value::as_str) else { continue };
        let Some(&(_, limit)) = LIMITS.iter().find(|(g, _)| *g == group) else { continue };
        if result.iter().filter(|r| group_of(r) == group).count() >= limit {
            continue;
        }
        let text_of = |k: &str| clean(item.get(k).and_then(Value::as_str).unwrap_or_default());
        let email = if group == "people" { text_of("email").to_lowercase() } else { String::new() };
        let email = if known.contains(&email) { email } else { String::new() };
        let src = item.get("src").and_then(Value::as_str).filter(|s| KINDS.contains(s)).unwrap_or_default();
        let Some(made) = make(group, &cut(&text_of("text"), 120), &email, src) else { continue };
        if !result.iter().any(|r| same(r, &made)) {
            result.push(made);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_is_text_and_trimmed() {
        assert_eq!(reference_text("\u{feff}a  \n\n\n\nb".as_bytes()).ok().as_deref(), Some("a\n\nb"));
        assert_eq!(reference_text(&[0xd6, 0xd0, 0xce, 0xc4]).ok().as_deref(), Some("中文"));
        assert!(reference_text(b"a\0b").is_err());
        assert!(reference_text(&vec![b'a'; REFERENCE_BYTES + 1]).is_err());
        let long = reference_text("字".repeat(REFERENCE_CHARS + 5).as_bytes()).unwrap_or_default();
        assert!(long.ends_with("……（后面的内容已省略）"));
    }

    #[test]
    fn a_cut_off_answer_keeps_the_whole_entries() {
        let make = |g: &str, t: &str, e: &str, s: &str| Some((g.to_owned(), t.to_owned(), e.to_owned(), s.to_owned()));
        let parsed = parse(
            r#"{"entries": [{"group": "role", "text": "甲", "src": "dir"}, {"group": "people", "text": "乙", "email": "A@x.cn"}, {"group": "ways", "te"#,
            &["a@x.cn".to_owned()],
            make,
            |a, b| a == b,
            |e| e.0.as_str(),
        )
        .unwrap_or_default();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].2, "a@x.cn");
        assert!(parse("没有列表", &[], make, |a, b| a == b, |e| e.0.as_str()).is_err());
        let many: Vec<Value> = (0..12).map(|i| json!({"group": "role", "text": format!("第{i}条")})).collect();
        let capped = parse(&json!({"entries": many}).to_string(), &[], make, |a, b| a == b, |e| e.0.as_str());
        assert_eq!(capped.map(|v| v.len()).unwrap_or_default(), 8);
    }

    #[test]
    fn material_names_each_part() {
        let d = Directory { name: "王".into(), dept: "交付部".into(), title: String::new() };
        let text = material(&Material {
            directory: Some(&d),
            tasks: &[(3, "BI".into(), "改报表\n第二行".into())],
            projects: &[("NG".into(), "watch".into(), String::new()), ("BI".into(), String::new(), "NG".into())],
            ..Material::default()
        });
        assert_eq!(
            text,
            "【通讯录里的用户】\n王 · 交付部\n\n【任务中心里未完成的任务】\n#3 BI 改报表 第二行\n\n【项目名单】\nNG（我关注）\nBI（NG 的系统）"
        );
        let messages = build_messages("", "");
        assert!(messages[0]["content"].as_str().is_some_and(|s| s.contains("「我」") && !s.contains("{open}")));
        assert!(messages[1]["content"].as_str().is_some_and(|s| s.contains("（没有材料）")));
    }
}
