//! 「总结整个会话」：会话里每封邮件按时间从早到晚，只给它新写的内容（引用的更早邮件去掉）。
//! 最多 20 封（最早 2 封和最新的），每封和总长都有上限。模型用编号指邮件，应用层把编号映射回邮件 id。

use crate::json::{line, lines, object};
use crate::material::{Marks, QUOTE, header, who};
use hy_core::{AppResult, ErrorCode};
use hy_mime::MessageDocument;
use serde::Serialize;
use serde_json::{Value, json};

pub const MAX_MAILS: usize = 20;
const HEAD: usize = 2;
const MAIL_CHARS: usize = 3000;
const TOTAL_CHARS: usize = 30000;
pub const THREAD_TOKENS: u32 = 1500;
const STEPS: usize = 8;
const ITEMS: usize = 5;
const ITEM_CHARS: usize = 200;
const PROMPT: &str = include_str!("prompts/thread.txt");

/// 这封新写的内容：看得见的正文，去掉引用的更早邮件和 `>` 开头的行。
pub fn own_text(doc: &MessageDocument) -> String {
    let raw = match &doc.html {
        Some(h) if !h.is_empty() => hy_mime::html_to_text(h),
        _ => doc.text.clone(),
    };
    let mut text = hy_core::text::tidy(&raw);
    if let Some(m) = QUOTE.find(&text) {
        text.truncate(m.start());
    }
    text.lines().filter(|l| !l.trim_start().starts_with('>')).collect::<Vec<_>>().join("\n").trim().to_owned()
}

/// 按时间排好的会话 →（要用的下标，中间省略了几封）。
pub fn pick(count: usize) -> (Vec<usize>, usize) {
    if count <= MAX_MAILS {
        return ((0..count).collect(), 0);
    }
    ((0..HEAD).chain(count - (MAX_MAILS - HEAD)..count).collect(), count - MAX_MAILS)
}

/// 会话里的一封。`document` 为 None：加密邮件，用户没有同意交给 AI。
#[derive(Clone, Copy, Debug)]
pub struct ThreadMail<'a> {
    pub date: &'a str,
    pub document: Option<&'a MessageDocument>,
}

pub fn build_messages(mails: &[ThreadMail<'_>], left_out: usize) -> Vec<Value> {
    let marks = Marks::new();
    let texts: Vec<String> = mails.iter().map(|m| m.document.map(own_text).unwrap_or_default()).collect();
    let total: usize = texts.iter().map(|t| t.chars().count().min(MAIL_CHARS)).sum();
    let cap = if total <= TOTAL_CHARS { MAIL_CHARS } else { (TOTAL_CHARS / mails.len().max(1)).max(500) };
    let mut parts: Vec<String> = mails
        .iter()
        .zip(&texts)
        .enumerate()
        .map(|(i, (mail, text))| {
            let h = |k: &str| mail.document.map(|d| header(&d.headers, k)).unwrap_or_default();
            let date = if mail.date.is_empty() { h("date") } else { mail.date.to_owned() };
            let mut lines = vec![format!("邮件 {}", i + 1), format!("时间：{date}")];
            if mail.document.is_none() {
                lines.push("（加密邮件，用户没有同意发送，内容未提供）".into());
            } else {
                lines.push(format!("发件人：{}", who(&h("from"), 1)));
                if !h("to").is_empty() {
                    lines.push(format!("收件人：{}", who(&h("to"), 5)));
                }
                let body = if text.chars().count() <= cap {
                    text.clone()
                } else {
                    format!("{}……（后面省略）", text.chars().take(cap).collect::<String>())
                };
                lines.push(format!("正文：\n{}", if body.is_empty() { "（没有新写的内容）" } else { &body }));
            }
            lines.join("\n")
        })
        .collect();
    if left_out > 0 {
        parts.insert(HEAD.min(parts.len()), format!("（中间还有 {left_out} 封邮件没有提供）"));
    }
    let material = marks.clean(&parts.join("\n\n"));
    vec![
        json!({"role": "system", "content": PROMPT.replace("{open}", &marks.open).replace("{close}", &marks.close)}),
        json!({"role": "user", "content": format!("请总结下面这个会话。\n{}\n{material}\n{}", marks.open, marks.close)}),
    ]
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub n: usize,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ThreadSummary {
    pub conclusion: String,
    pub timeline: Vec<Step>,
    pub open: Vec<String>,
    pub actions: Vec<String>,
}

fn number(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// 编号必须在 1..=count 之内。
pub fn parse(content: &str, count: usize) -> AppResult<ThreadSummary> {
    let value = object(content)?;
    let open = lines(value.get("open"), ITEM_CHARS, ITEMS)?;
    let actions = lines(value.get("actions"), ITEM_CHARS, ITEMS)?;
    let timeline: Vec<Step> = value
        .get("timeline")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|step| {
            let n = usize::try_from(number(step.get("n"))?).ok()?;
            let text = line(step.get("text"), ITEM_CHARS);
            ((1..=count).contains(&n) && !text.is_empty()).then_some(Step { n, text })
        })
        .take(STEPS)
        .collect();
    let conclusion = line(value.get("conclusion"), ITEM_CHARS);
    if conclusion.is_empty() && timeline.is_empty() {
        return Err(ErrorCode::AiBadResponse.into());
    }
    Ok(ThreadSummary { conclusion, timeline, open, actions })
}

/// 时间线上的发件人：只有显示名，不给地址。
pub fn sender(doc: &MessageDocument) -> String {
    let name = who(&header(&doc.headers, "from"), 1);
    match name.rfind('（') {
        Some(i) if name.ends_with('）') => name[..i].to_owned(),
        _ => name,
    }
}
