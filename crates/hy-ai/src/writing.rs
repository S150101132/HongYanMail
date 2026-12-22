//! AI 写信、帮我起草回复、口述成信：提示与校验过的输出。
//!
//! 用户的话和原邮件都放在随机边界里（可能是粘贴的邮件）。模型从不挑收件人；草稿是用户再改的纯文本。

use crate::json::{line, object};
use crate::language::room;
use crate::material::{Marks, mail_material, mail_text};
use crate::thread::own_text;
use hy_core::{AppError, AppResult, ErrorCode};
use hy_mime::MessageDocument;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

pub const MAX_TEXT: usize = 8000;
const MAX_NOTE: usize = 300;
const POINTS: usize = 8;
const POINT_CHARS: usize = 120;
pub const WRITE_TOKENS: u32 = 2000;
pub const IDEA_TOKENS: u32 = 500;
const IDEAS: usize = 3;
/// 口述成信保留最近几轮修改意见。
const ROUNDS: usize = 5;
const SAMPLES: usize = 3;
const SAMPLE_CHARS: usize = 600;
/// 离结尾这么近的落款就是签名的开始。
const SIGNOFF_LINES: usize = 12;

const IDEA: &str = include_str!("prompts/idea.txt");
const DRAFT: &str = include_str!("prompts/draft.txt");
const NEW_MAIL: &str = include_str!("prompts/new_mail.txt");
const NOTE: &str = include_str!("prompts/note.txt");
const STYLE: &str = include_str!("prompts/style.txt");

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

static SIGNATURE_AT: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)<[a-z]+[^>]*class="[^"]*\bhy-(?:signature|quote)\b"#));
/// 只认 ASCII：「财务部abc@x.com发个邮件」里是 abc@x.com。
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9_.+-]+@[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)+"));
/// 贪婪匹配从最左边的数字开始、吃到最后一个数字，等价于原版的前后“不是数字”。
static PHONE: LazyLock<Regex> = LazyLock::new(|| re(r"\+?\d[\d -]{7,}\d"));
static SIGNOFF: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)^\s*(?:(?:best|kind|warm|warmest|many thanks (?:and|&)|thanks (?:and|&))\s+regards|regards|best wishes|best|cheers|",
        r"(?:yours\s+)?(?:sincerely|faithfully|truly)|此致|此致敬礼|敬礼|顺祝商祺|顺颂商祺|顺祝时祺|祝好)\s*[,，.。!！]?\s*$"
    ))
});
static CONTACT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^\s*(?:[MTEFP]|Mob|Mobile|Tel|Phone|Fax|Email|E-mail|手机|电话|传真|邮箱)\s*[:：]"));
static FENCE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*```[a-z]*\s*|\s*```\s*$"));
static BLANKS: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));

fn clean(value: &str, limit: usize) -> String {
    hy_core::text::squash(value, limit)
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::AiInvalidInput)
}

/// 用户交来的文字：不能为空，不超过上限。
pub fn check_text(text: &str, limit: usize) -> AppResult<String> {
    let text = text.replace("\r\n", "\n").trim().to_owned();
    if text.is_empty() {
        return Err(invalid());
    }
    if text.chars().count() > limit {
        return Err(ErrorCode::AiTextTooLong.into());
    }
    Ok(text)
}

/// 已发邮件里用户自己写的部分，作写作风格样例：去掉引用和签名（鸿雁做了标记；`signature` 是别处发出的邮件的签名文字），
/// 地址和电话遮住，最多 600 字；太短（不到 20 字）就是空的。
pub fn style_sample(doc: &MessageDocument, signature: &str) -> String {
    let mut html = doc.html.clone();
    if let Some(h) = html.as_mut()
        && let Some(m) = SIGNATURE_AT.find(h)
    {
        h.truncate(m.start());
    }
    let mut text = own_text(&MessageDocument { html, text: doc.text.clone(), ..MessageDocument::default() });
    let signature = signature.trim();
    if !signature.is_empty()
        && let Some(i) = text.find(signature)
    {
        text.truncate(i);
    }
    let text = ADDRESS.replace_all(&text, "【邮箱】");
    let text = PHONE.replace_all(&text, "【电话】").trim().to_owned();
    if text.chars().count() >= 20 { text.chars().take(SAMPLE_CHARS).collect() } else { String::new() }
}

fn with_mail(doc: &MessageDocument, date: &str) -> (Marks, String) {
    let marks = Marks::new();
    let material = marks.clean(&mail_material(doc, date));
    (marks, material)
}

fn system(prompt: &str, marks: &Marks) -> String {
    prompt.replace("{open}", &marks.open).replace("{close}", &marks.close)
}

pub fn idea_messages(doc: &MessageDocument, date: &str) -> Vec<Value> {
    let (marks, material) = with_mail(doc, date);
    vec![
        json!({"role": "system", "content": system(IDEA, &marks)}),
        json!({"role": "user", "content": format!("请给出回复方向。\n{}\n{material}\n{}", marks.open, marks.close)}),
    ]
}

/// 起草卡片上要写的要点：最多 8 条，每条 120 字。
pub fn clean_points(points: &[String]) -> Vec<String> {
    points.iter().take(POINTS).map(|p| clean(p, POINT_CHARS)).filter(|p| !p.is_empty()).collect()
}

fn wanted(points: &[String]) -> String {
    points.iter().map(|p| format!("- {p}\n")).collect()
}

pub fn draft_messages(
    doc: &MessageDocument,
    idea: &str,
    note: &str,
    date: &str,
    points: &[String],
) -> AppResult<Vec<Value>> {
    let (idea, note) = (clean(idea, 100), clean(note, MAX_NOTE));
    if idea.is_empty() && note.is_empty() && points.is_empty() {
        return Err(invalid());
    }
    let (marks, material) = with_mail(doc, date);
    let mut want = String::new();
    if !idea.is_empty() {
        want.push_str(&format!("回复方向：{idea}\n"));
    }
    if !note.is_empty() {
        want.push_str(&format!("用户的补充说明：{note}\n"));
    }
    if !points.is_empty() {
        want.push_str(&format!("要写的要点：\n{}", wanted(points)));
    }
    Ok(vec![
        json!({"role": "system", "content": system(DRAFT, &marks)}),
        json!({"role": "user", "content": format!("{}\n{material}\n{}\n\n{want}请起草回复正文。", marks.open, marks.close)}),
    ])
}

/// 就一项任务写新邮件（助理的 draft_new）：任务字段和邮件文字一样当资料。
pub fn new_messages(
    purpose: &str,
    points: &[String],
    names: &[String],
    task: &BTreeMap<String, String>,
) -> AppResult<Vec<Value>> {
    let purpose = clean(purpose, 100);
    if purpose.is_empty() && points.is_empty() {
        return Err(invalid());
    }
    let marks = Marks::new();
    let fields = [("system", "系统"), ("content", "任务内容"), ("latest", "最新进展"), ("next", "下一步")];
    let material: String = fields
        .iter()
        .filter_map(|(k, label)| {
            task.get(*k).filter(|v| !v.is_empty()).map(|v| format!("{label}：{}\n", clean(v, 600)))
        })
        .collect();
    let material = marks.clean(if material.is_empty() { "（没有任务资料）" } else { &material });
    let who: Vec<String> = names.iter().take(10).filter(|n| !n.trim().is_empty()).map(|n| clean(n, 40)).collect();
    let who = if who.is_empty() { "（收件人由用户填写）".to_owned() } else { who.join("、") };
    let mut want = String::new();
    if !purpose.is_empty() {
        want.push_str(&format!("目的：{purpose}\n"));
    }
    if !points.is_empty() {
        want.push_str(&format!("要写的要点：\n{}", wanted(points)));
    }
    Ok(vec![
        json!({"role": "system", "content": system(NEW_MAIL, &marks)}),
        json!({"role": "user", "content": format!("{}\n{material}{}\n\n收件人：{who}\n{want}请起草邮件正文。", marks.open, marks.close)}),
    ])
}

/// 口述成信的写法：新邮件、回复、转发、按收到的邮件另写。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    New,
    Reply,
    Forward,
    Followup,
}

/// 口述成信的输入。`to`/`cc` 是标了（同事）/（外部）的显示名；`rounds` 是（较早的一版，用户的修改意见），从早到晚；
/// `samples` 是用户写给同类人的已发邮件的风格样例。
#[derive(Clone, Debug)]
pub struct NoteRequest<'a> {
    pub note: &'a str,
    pub subject: &'a str,
    pub to: &'a [String],
    pub cc: &'a [String],
    pub document: Option<&'a MessageDocument>,
    pub date: &'a str,
    pub how: How,
    pub rounds: &'a [(String, String)],
    pub samples: &'a [String],
}

pub fn note_messages(r: &NoteRequest<'_>) -> AppResult<Vec<Value>> {
    let marks = Marks::new();
    let names = |items: &[String]| {
        let v: Vec<String> = items.iter().take(20).map(|x| clean(x, 80)).filter(|x| !x.is_empty()).collect();
        if v.is_empty() { "（无）".to_owned() } else { v.join("、") }
    };
    let mut material = format!("用户的口述：\n{}\n", check_text(r.note, MAX_TEXT)?);
    if let Some(doc) = r.document {
        let what = match r.how {
            How::Forward => "要转发的原邮件",
            How::Followup => "收到的邮件（这封新邮件是按它的要求另外写给收件人的，收件人没看过它，要把事情说清楚）",
            _ => "要回复的原邮件",
        };
        material.push_str(&format!("\n{what}：\n{}\n", mail_material(doc, r.date)));
    }
    let samples: Vec<String> = r
        .samples
        .iter()
        .filter(|s| !s.trim().is_empty())
        .take(SAMPLES)
        .map(|s| s.chars().take(SAMPLE_CHARS).collect())
        .collect();
    for (n, s) in samples.iter().enumerate() {
        material.push_str(&format!("\n用户以前写的邮件（风格样例 {}）：\n{s}\n", n + 1));
    }
    let material = marks.clean(&material);
    let kind = match r.how {
        How::Reply => "回复",
        How::Forward => "转发",
        How::Followup => "新邮件（按收到的邮件的要求另外写的）",
        How::New => "新邮件",
    };
    let subject = clean(r.subject, 200);
    let head = format!(
        "这封邮件是{kind}。\n主题：{}\n主送：{}\n抄送：{}\n",
        if subject.is_empty() { "（未填）" } else { &subject },
        names(r.to),
        names(r.cc)
    );
    let mut prompt = system(NOTE, &marks);
    if !samples.is_empty() {
        prompt.push_str(STYLE);
    }
    let mut messages = vec![
        json!({"role": "system", "content": prompt}),
        json!({"role": "user", "content": format!("{head}{}\n{material}{}\n\n请写成邮件正文。", marks.open, marks.close)}),
    ];
    for (text, want) in r.rounds.iter().rev().take(ROUNDS).rev() {
        let want = clean(want, MAX_NOTE);
        if want.is_empty() {
            return Err(invalid());
        }
        messages.push(json!({"role": "assistant", "content": check_text(text, MAX_TEXT)?}));
        messages.push(json!({"role": "user", "content": format!("用户对上面这一版的修改意见：{want}\n请按意见改好，输出完整的邮件正文。")}));
    }
    Ok(messages)
}

/// 邮件正文里写出的地址（小写），去掉 `leave_out`（发件人、自己）：回复方向只能写给这些地址。
pub fn mail_addresses(doc: &MessageDocument, leave_out: &[String]) -> BTreeSet<String> {
    let (text, _) = mail_text(doc);
    let out: BTreeSet<String> = leave_out.iter().map(|a| a.to_lowercase()).collect();
    ADDRESS.find_iter(&text).map(|m| m.as_str().to_lowercase()).filter(|a| !out.contains(a)).collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Idea {
    pub label: String,
    pub hint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// 方向的 "to" 只有是邮件里写出的地址才保留：模型能指向邮件给的地址，不能编一个。
pub fn parse_ideas(content: &str, addresses: &BTreeSet<String>) -> AppResult<Vec<Idea>> {
    let value = object(content)?;
    let items = value.get("ideas").and_then(Value::as_array).ok_or_else(|| AppError::new(ErrorCode::AiBadResponse))?;
    let mut ideas: Vec<Idea> = Vec::new();
    for i in items.iter().filter(|i| i.is_object()) {
        let to = line(i.get("to"), 200).to_lowercase();
        let keep = addresses.contains(&to) && !ideas.iter().any(|x| x.to.is_some());
        ideas.push(Idea {
            label: line(i.get("label"), room(20)),
            hint: line(i.get("hint"), room(80)),
            to: keep.then_some(to),
        });
    }
    ideas.retain(|i| !i.label.is_empty());
    if !ideas.iter().any(|i| i.to.is_some()) {
        // 模型在文字里写了地址却没填 "to"：从文字里取（只认唯一的一个）。
        for idea in &mut ideas {
            let text = format!("{} {}", idea.label, idea.hint);
            let named: BTreeSet<String> =
                ADDRESS.find_iter(&text).map(|m| m.as_str().to_lowercase()).filter(|a| addresses.contains(a)).collect();
            if named.len() == 1 {
                idea.to = named.into_iter().next();
                break;
            }
        }
    }
    // 另写新邮件的方向排第一（提示里这样要求）。
    ideas.sort_by_key(|i| i.to.is_none());
    ideas.truncate(IDEAS);
    if ideas.is_empty() {
        return Err(ErrorCode::AiBadResponse.into());
    }
    Ok(ideas)
}

/// 流式文字交给编辑器之前：去掉代码围栏、多余空行、落款和签名（撰写窗口会加用户自己的）。
/// `me`：用户的名字和地址，结尾含有它们的行也算签名。
pub fn tidy_draft(text: &str, me: &[String]) -> String {
    let text = FENCE.replace_all(&text.replace("\r\n", "\n"), "").into_owned();
    let text = BLANKS.replace_all(&text, "\n\n");
    let mut lines: Vec<&str> = text.trim().split('\n').collect();
    let floor = lines.len().saturating_sub(SIGNOFF_LINES);
    if let Some(n) = (floor.max(1)..lines.len()).rev().find(|&n| SIGNOFF.is_match(lines[n])) {
        lines.truncate(n);
    }
    let names: Vec<String> = me.iter().filter(|m| m.trim().chars().count() >= 2).map(|m| m.to_lowercase()).collect();
    while lines.len() > 1 {
        let last = lines[lines.len() - 1];
        let lower = last.to_lowercase();
        if last.trim().is_empty() || CONTACT.is_match(last) || names.iter().any(|m| lower.contains(m.as_str())) {
            lines.pop();
        } else {
            break;
        }
    }
    lines.join("\n").trim().to_owned()
}
