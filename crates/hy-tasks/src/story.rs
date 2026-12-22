//! 事件演进图（原系统 `tasks/story.py` 的非 AI 部分）：任务的环节，最新的在前。
//!
//! 环节来自「进展与历史记录」列（一行带日期的，连同后面不带日期的行，是一个环节；导入的任务整段过去都在这里），
//! 以及鸿雁里没在那一列留下行的修改（编辑、撤销）和单独关联的邮件。每个环节有标题、一句摘要和类型（图标用）：
//! 设置了 AI 时由 AI 起（加密保存，每个环节只起一次，见 hy-ai `story`），否则从文字本身取。

use crate::rules::Task;
use hy_core::i18n::{self, Lang};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:用户(?:已)?(?:确认|反馈|更正|表示|说明)?|本轮|补充)[：:，,\s]*").unwrap_or_else(|_| unreachable!())
});
static LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{4}-[0-9]{2}-[0-9]{2})[：:\s]*(.*)$").unwrap_or_else(|_| unreachable!()));
static CUT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[，。；;,.!！?？：:\n（(]").unwrap_or_else(|_| unreachable!()));

/// 一条事件：（序号，审核状态，事件）。
pub type Event = (i64, String, Value);

fn event_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "created" => "start",
        "completed" => "done",
        "canceled" => "cancel",
        "reopened" => "reopen",
        "edited" | "undone" | "external" => "change",
        "progress" => "progress",
        _ => return None,
    })
}

pub fn event_title(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "created" => "新建任务",
        "edited" => "修改任务信息",
        "undone" => "撤销修改",
        "external" => "采纳 Excel 修改",
        "completed" => "完成",
        "canceled" => "取消",
        "reopened" => "重新打开",
        "progress" => "记录进展",
        _ => return None,
    })
}

fn field_text(field: &str) -> &str {
    match field {
        "system" => "系统",
        "content" => "任务内容",
        "priority" => "优先级",
        "status" => "状态",
        "latest" => "最新进展",
        "owner" => "负责人",
        "start" => "开始日期",
        "due" => "计划完成日期",
        "end" => "结束日期",
        "blockers" => "阻塞与依赖",
        "next" => "下一步",
        "updated" => "最近更新日期",
        "history" => "历史记录",
        "acceptance" => "验收标准",
        other => other,
    }
}

pub fn key_of(day: &str, text: &str) -> String {
    Sha256::digest(format!("{day}\n{text}").as_bytes()).iter().take(10).map(|b| format!("{b:02x}")).collect()
}

/// [(日期或空, 文字, 第一行)]，按写下的顺序。
pub fn history_steps(history: &str) -> Vec<(String, String, String)> {
    let mut steps: Vec<(String, String, String)> = Vec::new();
    for raw in history.split('\n') {
        let line = raw.trim();
        if let Some(c) = LINE.captures(line) {
            steps.push((c[1].to_owned(), c[2].trim().to_owned(), line.to_owned()));
        } else if !line.is_empty() {
            match steps.last_mut() {
                Some(last) => {
                    last.1.push('\n');
                    last.1.push_str(line);
                }
                None => steps.push((String::new(), line.to_owned(), line.to_owned())),
            }
        }
    }
    steps
}

fn changes_text(changes: &Map<String, Value>) -> String {
    let names: Vec<&str> =
        changes.keys().filter(|f| *f != "updated" && *f != "history").map(|f| field_text(f)).collect();
    if names.is_empty() { String::new() } else { format!("修改了{}", names.join("、")) }
}

/// 一次修改在历史记录列后面加的第一行；没加时为空。change：[之前, 之后]。
pub fn added_line(change: Option<&Value>) -> String {
    let pair = change.and_then(Value::as_array);
    let (Some(before), Some(after)) = (pair.and_then(|p| p.first()?.as_str()), pair.and_then(|p| p.get(1)?.as_str()))
    else {
        return String::new();
    };
    after
        .strip_prefix(before)
        .map(|rest| rest.trim_start_matches('\n').split('\n').next().unwrap_or_default().trim().to_owned())
        .unwrap_or_default()
}

/// 被撤销的事件和撤销事件本身（演进图和周报都不显示）。
pub fn undone_seqs(events: &[Event]) -> BTreeSet<i64> {
    let mut out: BTreeSet<i64> =
        events.iter().filter_map(|(_, _, e)| e.get("undoes").and_then(Value::as_i64)).collect();
    out.extend(
        events.iter().filter(|(_, _, e)| e.get("kind").and_then(Value::as_str) == Some("undone")).map(|(s, _, _)| *s),
    );
    out
}

fn history_change(e: &Value) -> Option<&Value> {
    e.get("changes").and_then(|c| c.get("history"))
}

/// 历史记录列里看得见的行：[(序号, (日期, 文字, 第一行))]，去掉被撤销的修改加的行和撤销行（它们仍留在列里）。
pub fn visible_lines(history: &str, events: &[Event]) -> Vec<(usize, (String, String, String))> {
    let lines = history_steps(history);
    let skip = undone_seqs(events);
    let mut hidden: HashMap<String, usize> = HashMap::new();
    for (seq, _, e) in events {
        let added = added_line(history_change(e));
        if skip.contains(seq) && !added.is_empty() {
            *hidden.entry(added).or_default() += 1;
        }
    }
    let mut kept = Vec::new();
    for order in (0..lines.len()).rev() {
        // 被隐藏的行取最后一次出现（被撤销的那次）。
        match hidden.get_mut(&lines[order].2) {
            Some(n) if *n > 0 => *n -= 1,
            _ => kept.push(order),
        }
    }
    kept.sort_unstable();
    kept.into_iter().map(|o| (o, lines[o].clone())).collect()
}

/// 演进图的一个环节。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub day: String,
    pub text: String,
    /// 英文界面里和 text 不同时才有：鸿雁自己写的开头换成英文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
    /// history / event / mail
    pub source: String,
    pub kind: String,
    pub order: usize,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mails: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai: Option<bool>,
}

impl Step {
    /// 起好的名字（AI 或 fallback）放进环节；类型以名字的为准。
    pub fn name(&mut self, name: &Title) {
        self.title = Some(name.title.clone());
        self.summary = Some(name.summary.clone());
        self.kind.clone_from(&name.kind);
        self.ai = Some(name.ai);
    }
}

/// 一个环节的名字（AI 起的会加密保存，带版本）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Title {
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub ai: bool,
    #[serde(default = "first_version")]
    pub v: i64,
}

fn first_version() -> i64 {
    1
}

fn text_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn info(seq: i64, review: &str, e: &Value) -> Step {
    Step {
        seq: Some(seq),
        event: e.get("kind").and_then(Value::as_str).map(str::to_owned),
        actor: Some(e.get("actor").cloned().unwrap_or(Value::Null)),
        review: Some(review.to_owned()),
        mails: Some(e.get("mails").and_then(Value::as_array).cloned().unwrap_or_default()),
        basis: Some(text_of(e, "basis")),
        changes: Some(e.get("changes").and_then(Value::as_object).cloned().unwrap_or_default()),
        note: Some(text_of(e, "note")),
        at: Some(e.get("at").and_then(Value::as_f64).unwrap_or(0.0)),
        ..Step::default()
    }
}

/// 一个任务的环节，最新的在前。events：这个任务的事件，旧的在前。被撤销的修改和撤销本身留在变更记录和历史记录列里，不在这里。
pub fn build(task: &Task, events: &[Event], links: &[Value]) -> Vec<Step> {
    let skip = undone_seqs(events);
    let lines = history_steps(&task.history);
    let mut by_line: BTreeMap<String, Step> = BTreeMap::new();
    let mut extra: Vec<Step> = Vec::new();
    for (seq, review, e) in events {
        let kind = e.get("kind").and_then(Value::as_str).unwrap_or_default();
        if skip.contains(seq) || matches!(kind, "imported" | "linked" | "unlinked") || review == "rejected" {
            continue;
        }
        let added = added_line(history_change(e));
        if !added.is_empty() {
            by_line.entry(added).or_insert_with(|| info(*seq, review, e));
            continue;
        }
        if review != "confirmed" {
            continue; // 等审核的修改还不算演进。
        }
        let changes = e.get("changes").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut text = [text_of(e, "note"), changes_text(&changes)]
            .into_iter()
            .find(|t| !t.is_empty())
            .unwrap_or_else(|| event_title(kind).unwrap_or("修改").to_owned());
        if kind == "created" {
            let content = changes
                .get("content")
                .and_then(|c| c.get(1))
                .map_or_else(|| task.content.clone(), |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned));
            text = format!("新建任务：{}", content.chars().take(200).collect::<String>());
        }
        extra.push(Step {
            day: text_of(e, "date"),
            text,
            source: "event".into(),
            kind: event_kind(kind).unwrap_or("change").into(),
            ..info(*seq, review, e)
        });
    }
    let mut steps: Vec<Step> = Vec::new();
    for (order, (day, text, first)) in visible_lines(&task.history, events) {
        let step = match by_line.get(&first) {
            Some(i) => Step { kind: i.event.as_deref().and_then(event_kind).unwrap_or("progress").into(), ..i.clone() },
            None => Step { kind: "progress".into(), ..Step::default() },
        };
        steps.push(Step { day, text, source: "history".into(), order, ..step });
    }
    let linked: BTreeSet<String> =
        steps.iter().chain(&extra).flat_map(|s| s.mails.iter().flatten()).map(|m| text_of(m, "mid")).collect();
    for link in links {
        if linked.contains(&text_of(link, "mid")) {
            continue;
        }
        let subject = Some(text_of(link, "subject")).filter(|s| !s.is_empty()).unwrap_or_else(|| "（无主题）".into());
        let mail: Map<String, Value> = ["mid", "subject", "date", "from"]
            .iter()
            .map(|k| ((*k).to_owned(), link.get(*k).cloned().unwrap_or(Value::String(String::new()))))
            .collect();
        let day = match link.get("date") {
            Some(Value::String(s)) => s.chars().take(10).collect(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string().chars().take(10).collect(),
        };
        extra.push(Step {
            day,
            text: format!("关联邮件：{subject}"),
            source: "mail".into(),
            kind: "mail".into(),
            mails: Some(vec![Value::Object(mail)]),
            at: Some(link.get("at").and_then(Value::as_f64).unwrap_or(0.0)),
            ..Step::default()
        });
    }
    for (i, s) in extra.iter_mut().enumerate() {
        s.order = lines.len() + i;
    }
    steps.extend(extra);
    for s in &mut steps {
        s.key = key_of(&s.day, &s.text);
    }
    // 最新的在前：按日期，再按写下的时间；不带日期的（旧导入）在最后。
    steps.sort_by(|a, b| {
        let k =
            |s: &Step| (if s.day.is_empty() { "0000".to_owned() } else { s.day.clone() }, s.at.unwrap_or(0.0), s.order);
        let (x, y) = (k(a), k(b));
        y.0.cmp(&x.0).then(y.1.total_cmp(&x.1)).then(y.2.cmp(&x.2))
    });
    steps
}

/// 事件和字段的英文名（中文是存进键里的原文，不能跟着界面语言变）。
fn english(zh: &str) -> &str {
    match zh {
        "新建任务" => "New task",
        "修改任务信息" => "Task details changed",
        "撤销修改" => "Change undone",
        "采纳 Excel 修改" => "Excel change accepted",
        "完成" => "Done",
        "取消" => "Cancelled",
        "重新打开" => "Reopened",
        "记录进展" => "Progress recorded",
        "系统" => "system",
        "任务内容" => "task",
        "优先级" => "priority",
        "状态" => "status",
        "最新进展" => "latest progress",
        "负责人" => "owner",
        "开始日期" => "start date",
        "计划完成日期" => "due date",
        "结束日期" => "end date",
        "阻塞与依赖" => "blockers",
        "下一步" => "next step",
        "最近更新日期" => "last updated",
        "历史记录" => "history",
        "验收标准" => "acceptance criteria",
        other => other,
    }
}

/// 环节文字按界面语言显示：鸿雁自己写的那几种开头换成英文，用户和邮件的原文不动。`Step::text` 本身不变，它决定 AI 标题的键。
fn shown_text(step: &Step, lang: Lang) -> String {
    if lang == Lang::Zh {
        return step.text.clone();
    }
    match step.source.as_str() {
        "mail" => step.text.strip_prefix("关联邮件：").map(|s| format!("Linked mail: {s}")),
        "event" => step
            .text
            .strip_prefix("新建任务：")
            .map(|s| format!("New task: {s}"))
            .or_else(|| {
                let names = step.text.strip_prefix("修改了")?;
                Some(format!("Changed {}", names.split('、').map(english).collect::<Vec<_>>().join(", ")))
            })
            .or_else(|| Some(english(&step.text).to_owned())),
        _ => None,
    }
    .unwrap_or_else(|| step.text.clone())
}

/// 没有保存的 AI 标题时，从文字本身取。
pub fn fallback(step: &Step) -> Title {
    fallback_in(step, i18n::current())
}

/// 填上 `Step::shown`。
pub fn show(step: &mut Step) {
    step.shown = Some(shown_text(step, i18n::current())).filter(|t| *t != step.text);
}

fn fallback_in(step: &Step, lang: Lang) -> Title {
    let own = |zh: &'static str, en: &'static str| if lang == Lang::En { en } else { zh }.to_owned();
    let shown = shown_text(step, lang);
    let title = match (step.source.as_str(), step.event.as_deref().and_then(event_title)) {
        ("event", Some(t)) if lang == Lang::En => english(t).to_owned(),
        ("event", Some(t)) => t.to_owned(),
        ("mail", _) => own("关联邮件", "Linked mail"),
        _ => {
            let text = PREFIX.replace(&step.text, "");
            let first = CUT.split(&text).next().unwrap_or_default().trim().to_owned();
            let first = if first.is_empty() { own("进展", "Progress") } else { first };
            clip(&first, if lang == Lang::En && first.is_ascii() { 40 } else { 14 })
        }
    };
    Title { title, summary: clip(&shown.replace('\n', " "), 60), kind: step.kind.clone(), ai: false, v: 1 }
}

fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(limit).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_steps_translate_only_our_own_words() {
        let step = |source: &str, event: Option<&str>, text: &str| Step {
            source: source.into(),
            event: event.map(str::to_owned),
            text: text.into(),
            ..Step::default()
        };
        let en = |s: &Step| (fallback_in(s, Lang::En).title, shown_text(s, Lang::En));
        let own = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(en(&step("event", Some("created"), "新建任务：割接")), own("New task", "New task: 割接"));
        assert_eq!(
            en(&step("event", Some("edited"), "修改了状态、下一步")),
            own("Task details changed", "Changed status, next step")
        );
        assert_eq!(en(&step("mail", None, "关联邮件：Outage")), own("Linked mail", "Linked mail: Outage"));
        let progress = step("history", None, "Customer accepted the plan, next week we start");
        assert_eq!(en(&progress).0, "Customer accepted the plan");
        assert_eq!(fallback_in(&step("event", Some("edited"), "修改了状态"), Lang::Zh).summary, "修改了状态");
    }
}
