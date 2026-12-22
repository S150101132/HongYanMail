//! 问鸿雁：模型一轮一轮地通过工具检索和阅读，最后用 [M3] 这样的引用回答，引用变成来源卡片。
//!
//! 上限让一个问题有界：工具轮数、每轮调用数、读信数（由工具自己限）和总时长。用完了模型就用已有的信息回答。
//! 工具本身由应用层实现（ADR-0007）；这里只有循环、规则拼装、引用核对和一次校正。

use crate::guard::{normalize_answer, repair_messages};
use crate::language::for_reader;
use crate::material::with_profile;
use crate::prompts::ask as p;
use hy_core::i18n::pick;
use hy_core::{AppError, AppResult, ErrorCode};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub const MAX_ROUNDS: usize = 6;
pub const CALLS_PER_ROUND: usize = 4;
/// 超过这个时长就让模型用已有的信息回答。
pub const TIME_LIMIT: Duration = Duration::from_secs(120);
pub const ANSWER_TOKENS: u32 = 1200;
const ANSWER_CHARS: usize = 4000;
/// 随每个新问题带上的之前几轮问答。
const CHAT_TURNS: usize = 6;
/// 给追问列出的已知邮件和任务，最近的在前。
const CHAT_REFS: usize = 30;
/// 可以同时跑的只读工具。
const CONCURRENT: [&str; 11] = [
    "search_mail",
    "read_mail",
    "find_contact",
    "list_tasks",
    "read_task",
    "pending_mail",
    "memory_search",
    "followups",
    "list_groups",
    "read_note",
    "about_me",
];

static CITE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\s*([MT]\d+(?:\s*[,，、]\s*[MT]\d+)*)\s*\]").unwrap_or_else(|e| panic!("{e}")));
static CITE_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[,，、]\s*").unwrap_or_else(|e| panic!("{e}")));

/// 工具返回过的一封邮件。
#[derive(Clone, Debug, Default)]
pub struct MailRef {
    pub mid: String,
    pub subject: String,
    pub from_name: String,
    pub date: String,
    pub preview: String,
}

/// 工具返回过的一条任务。
#[derive(Clone, Debug, Default)]
pub struct TaskRef {
    pub id: i64,
    pub system: String,
    pub content: String,
    pub status: String,
    pub due: String,
}

/// 一次提问里工具攒下的状态（工具自己维护，循环结束后读）。
#[derive(Clone, Debug, Default)]
pub struct ToolState {
    pub mails: BTreeMap<String, MailRef>,
    /// None：只有邮件工具（问邮箱）；Some：助理（带任务工具）。
    pub tasks: Option<BTreeMap<String, TaskRef>>,
    pub read_refs: Vec<String>,
    pub encrypted: Vec<String>,
    pub plans: Vec<Value>,
    pub notes_read: Vec<(String, String)>,
    pub notes_saved: Vec<Value>,
}

/// 模型的一次回复。
#[derive(Clone, Debug, Default)]
pub struct Message {
    pub content: String,
    pub tool_calls: Vec<Call>,
}

/// 模型要调用的一个工具（与 hy-llm 的 ToolCall 同形；本层不依赖 hy-llm，应用层转换）。
#[derive(Clone, Debug, Default)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub extra: Option<Value>,
}

/// 一次模型调用：（消息，工具说明）→ 回复；工具说明为 None 时必须直接回答。
pub type Model<'a> = &'a mut dyn FnMut(&[Value], Option<&[Value]>) -> AppResult<Message>;

/// 问鸿雁的工具（应用层实现）。`run` 返回（给模型的结果，给界面的步骤）。
pub trait Tools: Sync {
    fn specs(&self) -> Vec<Value>;
    fn run(&self, name: &str, arguments: &str) -> (Value, Value);
    /// 一封邮件 / 一条任务的一行说明（给追问和“正在看的”用）。
    fn note(&self, reference: &str) -> String;
    fn state(&self) -> ToolState;
}

/// 一次提问的上下文。
#[derive(Clone, Debug, Default)]
pub struct Ask<'a> {
    pub question: &'a str,
    pub today: &'a str,
    /// 之前的（问题，回答）。
    pub history: &'a [(String, String)],
    /// 之前回答里出现过的编号。
    pub known: &'a [String],
    /// 阅读窗格里开着的邮件编号。
    pub current: Option<&'a str>,
    /// 任务页选中的任务编号（只有助理有）。
    pub current_task: Option<&'a str>,
    /// 用户自己的名字和地址。
    pub me: &'a str,
    /// 「关于我」。
    pub about: &'a str,
    /// 回答违反约定时校正一次。
    pub repair: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Source {
    #[serde(rename = "ref")]
    pub reference: String,
    pub mid: String,
    pub subject: String,
    #[serde(rename = "fromName")]
    pub from_name: String,
    pub date: String,
    pub snippet: String,
    pub cited: bool,
    pub read: bool,
    pub encrypted: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaskCard {
    #[serde(rename = "ref")]
    pub reference: String,
    pub id: i64,
    pub system: String,
    pub content: String,
    pub status: String,
    pub due: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Answer {
    pub answer: String,
    pub sources: Vec<Source>,
    pub tasks: Vec<TaskCard>,
    pub steps: Vec<Value>,
    pub rounds: usize,
    pub limited: bool,
    pub encrypted: usize,
    pub plans: Vec<Value>,
    pub notes: Vec<Value>,
    #[serde(rename = "notesSaved")]
    pub notes_saved: Vec<Value>,
    pub repaired: bool,
}

/// 去掉工具没返回过的编号的引用。→（回答，引用的编号按出现顺序）
fn cited(answer: &str, known: &dyn Fn(&str) -> bool) -> (String, Vec<String>) {
    let mut order: Vec<String> = Vec::new();
    let text = CITE.replace_all(answer, |c: &regex::Captures<'_>| {
        let refs: Vec<&str> = CITE_SPLIT.split(&c[1]).filter(|r| known(r)).collect();
        for r in &refs {
            if !order.iter().any(|o| o == r) {
                order.push((*r).to_owned());
            }
        }
        if refs.is_empty() { String::new() } else { format!("[{}]", refs.join(", ")) }
    });
    (text.into_owned(), order)
}

fn rules(names: &[String], has_tasks: bool) -> String {
    if !has_tasks {
        return String::new();
    }
    let has = |n: &str| names.iter().any(|x| x == n);
    let mut out = p::TASK_RULES.to_owned();
    if has("plan_tasks") {
        out.push_str(p::PLAN_RULES);
        out.push_str(if has("draft_reply") { p::DRAFT_RULES } else { p::NO_DRAFT_RULES });
    } else {
        out.push_str(p::READ_ONLY_RULES);
    }
    for (tool, rule) in
        [("plan_mail", p::MAIL_RULES), ("remember_me", p::REMEMBER_RULES), ("save_note", p::SAVE_NOTE_RULES)]
    {
        if has(tool) {
            out.push_str(rule);
        }
    }
    out
}

fn tool_message(id: &str, result: &Value) -> Value {
    json!({"role": "tool", "tool_call_id": id, "content": result.to_string()})
}

fn too_many() -> Value {
    json!({"error": format!("每轮最多调用 {CALLS_PER_ROUND} 次工具")})
}

/// `call(messages, specs)`：一次模型调用（specs 为 None 时不给工具，必须回答）。
pub fn ask(
    a: &Ask<'_>,
    call: Model<'_>,
    tools: &dyn Tools,
    progress: &mut dyn FnMut(&Value, usize),
    cancelled: &dyn Fn() -> bool,
) -> AppResult<Answer> {
    let specs = tools.specs();
    let names: Vec<String> = specs.iter().filter_map(|s| s["function"]["name"].as_str()).map(str::to_owned).collect();
    let before = tools.state();
    let has_tasks = before.tasks.is_some();
    let mut system = p::SYSTEM_PROMPT.replace("{today}", a.today) + &rules(&names, has_tasks);
    if !a.me.is_empty() {
        system.push('\n');
        system.push_str(&p::ME_NOTE.replace("{me}", a.me));
    }
    let messages = with_profile(vec![json!({"role": "system", "content": system})], a.about);
    let mut messages = for_reader(messages, "回答、计划的 summary、起草的 purpose 和 points ");
    let is_known =
        |r: &str, s: &ToolState| s.mails.contains_key(r) || s.tasks.as_ref().is_some_and(|t| t.contains_key(r));
    let known: Vec<&String> = a
        .known
        .iter()
        .filter(|r| is_known(r, &before) && Some(r.as_str()) != a.current && Some(r.as_str()) != a.current_task)
        .collect();
    let known = &known[known.len().saturating_sub(CHAT_REFS)..];
    if !a.history.is_empty() && !known.is_empty() {
        let lines: Vec<String> = known.iter().rev().map(|r| tools.note(r)).collect();
        messages.push(json!({"role": "system", "content": format!("{}{}", p::CHAT_NOTE, lines.join("\n"))}));
    }
    if let Some(c) = a.current.filter(|c| before.mails.contains_key(*c)) {
        messages.push(json!({"role": "system", "content": p::CURRENT_NOTE.replace("{line}", &tools.note(c))}));
    }
    if let Some(c) = a.current_task.filter(|c| before.tasks.as_ref().is_some_and(|t| t.contains_key(*c))) {
        messages.push(json!({"role": "system", "content": p::CURRENT_TASK_NOTE.replace("{line}", &tools.note(c))}));
    }
    for (asked, answered) in &a.history[a.history.len().saturating_sub(CHAT_TURNS)..] {
        messages.push(json!({"role": "user", "content": asked}));
        messages.push(json!({"role": "assistant", "content": answered}));
    }
    messages.push(json!({"role": "user", "content": a.question}));

    let (start, mut rounds, mut steps) = (Instant::now(), 0, Vec::new());
    let (message, final_round) = loop {
        if cancelled() {
            return Err(ErrorCode::AiCancelled.into());
        }
        let last = rounds >= MAX_ROUNDS || start.elapsed() > TIME_LIMIT;
        if last {
            messages.push(json!({"role": "user", "content": p::WRAP_UP}));
        }
        let message = call(&messages, if last { None } else { Some(&specs) })?;
        if last || message.tool_calls.is_empty() {
            break (message, last);
        }
        rounds += 1;
        let calls = &message.tool_calls;
        let wire: Vec<Value> = calls
            .iter()
            .map(|c| {
                let mut v =
                    json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.arguments}});
                if let Some(extra) = &c.extra {
                    v["extra_content"] = extra.clone();
                }
                v
            })
            .collect();
        messages.push(json!({"role": "assistant", "content": message.content, "tool_calls": wire}));
        let active = &calls[..calls.len().min(CALLS_PER_ROUND)];
        let outcomes: Vec<(Value, Value)> =
            if active.len() > 1 && active.iter().all(|c| CONCURRENT.contains(&c.name.as_str())) {
                std::thread::scope(|s| {
                    let handles: Vec<_> =
                        active.iter().map(|c| s.spawn(move || tools.run(&c.name, &c.arguments))).collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().unwrap_or_else(|_| (json!({"error": "tool failed"}), Value::Null)))
                        .collect()
                })
            } else {
                let mut out = Vec::new();
                for c in active {
                    if cancelled() {
                        return Err(ErrorCode::AiCancelled.into());
                    }
                    out.push(tools.run(&c.name, &c.arguments));
                }
                out
            };
        for (c, (result, step)) in active.iter().zip(outcomes) {
            if cancelled() {
                return Err(ErrorCode::AiCancelled.into());
            }
            steps.push(step);
            progress(&steps[steps.len() - 1], steps.len());
            messages.push(tool_message(&c.id, &result));
        }
        for c in &calls[active.len()..] {
            messages.push(tool_message(&c.id, &too_many()));
        }
    };

    let answer = message.content.trim().to_owned();
    if answer.is_empty() {
        return Err(AppError::new(ErrorCode::AiBadResponse));
    }
    let state = tools.state();
    let all: Vec<String> = state.mails.keys().chain(state.tasks.iter().flat_map(BTreeMap::keys)).cloned().collect();
    let known_ref = |r: &str| all.iter().any(|x| x == r);
    let finish = |text: &str| {
        let text: String = normalize_answer(text, &all).chars().take(ANSWER_CHARS).collect();
        cited(&text, &known_ref)
    };
    let (mut answer, mut refs) = finish(&answer);
    let mut repaired = false;
    if a.repair && !final_round && answer.chars().count() >= 20 {
        let task_read = state.tasks.as_ref().is_some_and(|t| refs.iter().any(|r| t.contains_key(r)));
        let has_reads = !state.read_refs.is_empty() || task_read;
        let plans = !state.plans.is_empty();
        if let Some(fix) = repair_messages(&answer, &all, plans, has_reads && !plans, !refs.is_empty()) {
            let fix = for_reader(fix, "修正后的回答");
            let fixed = call(&fix, None)?.content.trim().to_owned();
            if !fixed.is_empty() {
                (answer, refs) = finish(&fixed);
                repaired = true;
            }
        }
    }
    let (cited_tasks, cited_mails): (Vec<String>, Vec<String>) = refs.into_iter().partition(|r| r.starts_with('T'));
    let mut shown = cited_mails.clone();
    for r in state.read_refs.iter().chain(&state.encrypted) {
        if !shown.contains(r) {
            shown.push(r.clone());
        }
    }
    let snippet = |s: &str| hy_core::text::squash(s, 120);
    let sources = shown
        .iter()
        .filter_map(|r| {
            let m = state.mails.get(r)?;
            Some(Source {
                reference: r.clone(),
                mid: m.mid.clone(),
                subject: if m.subject.is_empty() {
                    pick("（无主题）", "(No subject)").into()
                } else {
                    m.subject.clone()
                },
                from_name: m.from_name.clone(),
                date: m.date.clone(),
                snippet: snippet(&m.preview),
                cited: cited_mails.contains(r),
                read: state.read_refs.contains(r),
                encrypted: state.encrypted.contains(r),
            })
        })
        .collect();
    let tasks = cited_tasks
        .iter()
        .filter_map(|r| {
            let t = state.tasks.as_ref()?.get(r)?;
            Some(TaskCard {
                reference: r.clone(),
                id: t.id,
                system: t.system.clone(),
                content: snippet(&t.content),
                status: t.status.clone(),
                due: t.due.clone(),
            })
        })
        .collect();
    Ok(Answer {
        answer,
        sources,
        tasks,
        steps,
        rounds,
        limited: final_round,
        encrypted: state.encrypted.len(),
        plans: state.plans.clone(),
        notes: state.notes_read.iter().map(|(id, title)| json!({"id": id, "title": title})).collect(),
        notes_saved: state.notes_saved.clone(),
        repaired,
    })
}
