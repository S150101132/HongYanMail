//! 本机发送前检查：每次发送都跑，不联网、不用 AI。
//!
//! 刻意保持安静：只报比较有把握的问题——将来时说法里的过去日期、称呼的人不在主送里、
//! 正文里不是收件人的外部地址。问题与 AI 检查同形。

use chrono::{Datelike, NaiveDate};
use hy_core::say;
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

static FULL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(20[0-9][0-9])\s*[-/.年]\s*([0-9]{1,2})\s*[-/.月]\s*([0-9]{1,2})\s*[日号]?"));
static SHORT: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{1,2})\s*月\s*([0-9]{1,2})\s*[日号]"));
static SOON: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)将于|将在|请于|请在|定于|计划|安排|截止|最晚|之前|以前|前完成|前提交|前回复|前反馈|届时|会在|准备在|预计",
        r"|\bby\b|\bbefore\b|\bdeadline\b|\bdue\b|\bwill\b|\bplan"
    ))
});
static EMAIL: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)"));
static TITLES: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?:总|工|经理|老师|主任|部长|处长|科长|院长|局长|主管|博士|教授|先生|女士|小姐|总监|董事长|同学|兄|姐|哥)$")
});
static GROUPS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:各位|大家|全体|领导|同事|老师们|all|team|everyone|sir|madam|colleagues)"));
static ENGLISH: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:dear|hi|hello)\s+(?:mr\.?|ms\.?|mrs\.?|dr\.?)?\s*([A-Za-z][A-Za-z-]{1,30})\s*[,，:!]?\s*$")
});
static BARE_HELLO: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:你好|您好)|^(?:hi|hello|dear)\b"));
static CHINESE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(尊敬的)?\s*([一-龥]{1,6}?)\s*[,，:：!！]?\s*(你好|您好|好)?\s*[,，:：!！]?\s*$"));
static HAN: LazyLock<Regex> = LazyLock::new(|| re(r"[一-龥]"));

/// 日期前后看多少字有没有将来时的说法。
const WINDOW: usize = 15;
/// 没写年份的日期比今天早这么多天以上，多半是明年。
const OLD_DAYS: i64 = 180;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Issue {
    /// date / greeting / address
    pub kind: String,
    pub quote: String,
    pub advice: String,
}

fn day(y: &str, m: &str, d: &str) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)
}

fn preceded_by(text: &str, at: usize, bad: &dyn Fn(char) -> bool) -> bool {
    text[..at].chars().next_back().is_some_and(bad)
}

/// 前后 WINDOW 个字。
fn around(text: &str, start: usize, end: usize) -> &str {
    let from = text[..start].char_indices().rev().nth(WINDOW - 1).map_or(0, |(i, _)| i);
    let to = text[end..].char_indices().nth(WINDOW).map_or(text.len(), |(i, _)| end + i);
    &text[from..to]
}

pub fn past_dates(text: &str, today: NaiveDate) -> Vec<Issue> {
    let mut found: Vec<(usize, usize, Option<NaiveDate>)> = FULL
        .captures_iter(text)
        .filter_map(|c| {
            let m = c.get(0)?;
            (!preceded_by(text, m.start(), &|ch| ch.is_ascii_digit()))
                .then(|| (m.start(), m.end(), day(&c[1], &c[2], &c[3])))
        })
        .collect();
    let full = found.clone();
    let year = today.year().to_string();
    for c in SHORT.captures_iter(text) {
        let Some(m) = c.get(0) else { continue };
        if preceded_by(text, m.start(), &|ch| ch.is_ascii_digit() || "年/.-".contains(ch))
            || full.iter().any(|(s, e, _)| (*s..*e).contains(&m.start()))
        {
            continue;
        }
        found.push((m.start(), m.end(), day(&year, &c[1], &c[2])));
    }
    let mut issues: Vec<Issue> = Vec::new();
    for (start, end, value) in found {
        let Some(value) = value else { continue };
        let quote = text[start..end].trim().to_owned();
        if value >= today || (today - value).num_days() > OLD_DAYS || issues.iter().any(|i| i.quote == quote) {
            continue;
        }
        if SOON.is_match(around(text, start, end)) {
            let advice = say!(
                "{quote} 已经过去（今天是 {}月{}日），请确认日期。",
                "{quote} is in the past (today is {}/{}, month/day). Check the date.",
                today.month(),
                today.day()
            );
            issues.push(Issue { kind: "date".into(), quote, advice });
        }
    }
    issues
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default()
}

/// 称呼行叫的名字（「张总，你好」→「张」，「Dear Tom,」→「Tom」），没有就是空的。
pub fn greeting_name(text: &str) -> String {
    let line = first_line(text);
    if line.chars().count() > 30 {
        return String::new();
    }
    if let Some(c) = ENGLISH.captures(line) {
        return if GROUPS.is_match(&c[1]) { String::new() } else { c[1].to_owned() };
    }
    if BARE_HELLO.is_match(line) {
        return String::new();
    }
    let Some(c) = CHINESE.captures(line) else { return String::new() };
    let raw = &c[2];
    let hello = c.get(3).map(|m| m.as_str());
    // 只认明确的称呼：你好/您好、尊敬的、头衔（张总）或名字后跟冒号（王彪：）。「好的！」「收到，」不算。
    if !(c.get(1).is_some()
        || matches!(hello, Some("你好" | "您好"))
        || TITLES.is_match(raw)
        || line.ends_with([':', '：']))
    {
        return String::new();
    }
    let name = TITLES.replace(raw, "").into_owned();
    if name.is_empty() || GROUPS.is_match(raw) || name.chars().count() > 4 { String::new() } else { name }
}

/// 主送的人（名字，地址）。
pub fn greeting(text: &str, to: &[(String, String)]) -> Vec<Issue> {
    let name = greeting_name(text);
    if name.is_empty() || to.is_empty() {
        return Vec::new();
    }
    let folded = name.to_lowercase();
    let latin = folded.starts_with(|c: char| c.is_ascii_lowercase());
    for (label, mail) in to {
        let (label, mail) = (label.to_lowercase(), mail.to_lowercase());
        let local = mail.split('@').next().unwrap_or_default();
        if latin {
            if label.contains(&folded) || local.contains(&folded) {
                return Vec::new();
            }
        } else if !HAN.is_match(&label) || label.starts_with(&folded) || label.contains(&folded) {
            return Vec::new(); // 没有中文名的收件人排除不了。
        }
    }
    let line = first_line(text).to_owned();
    let advice = say!(
        "称呼「{line}」中的「{name}」不在主送人中，请确认收件人或称呼。",
        "“{name}” in the greeting “{line}” is not in To. Check the recipients or the greeting."
    );
    vec![Issue { kind: "greeting".into(), quote: line, advice }]
}

pub fn outside_addresses(text: &str, recipients: &[String], own_domains: &[String]) -> Vec<Issue> {
    let known: Vec<String> = recipients.iter().map(|r| r.to_lowercase()).collect();
    let own: Vec<String> = own_domains.iter().map(|d| d.to_lowercase()).collect();
    let mut issues: Vec<Issue> = Vec::new();
    for m in EMAIL.find_iter(text) {
        let address = m.as_str().to_lowercase().trim_end_matches('.').to_owned();
        let domain = address.rsplit('@').next().unwrap_or_default();
        if known.contains(&address) || own.iter().any(|d| d == domain) || issues.iter().any(|i| i.quote == address) {
            continue;
        }
        let advice = say!(
            "正文中的外部邮箱 {address} 不在收件人中，请确认是否应该出现在这里。",
            "The external address {address} in the text is not a recipient. Check that it belongs here."
        );
        issues.push(Issue { kind: "address".into(), quote: address, advice });
    }
    issues.truncate(3);
    issues
}

/// `text`：用户自己写的部分；`to`：主送（名字，地址）；`recipients`：全部地址。
pub fn check(
    text: &str,
    to: &[(String, String)],
    recipients: &[String],
    own_domains: &[String],
    today: NaiveDate,
) -> Vec<Issue> {
    let mut issues = past_dates(text, today);
    issues.extend(greeting(text, to));
    issues.extend(outside_addresses(text, recipients, own_domains));
    issues
}
