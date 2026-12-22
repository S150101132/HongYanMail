//! 理解卡片：每封新邮件在后台读一次 → 它对用户意味着什么。
//!
//! kind：act（要我做）、know（知会）、ignore（可以忽略），加一句要点、列表用的短标签、要用户做什么和期限、项目、
//! 值得记住的事实（工作记忆）。卡片只用于显示：不能发信、移动、删除或改任务。用户的纠正变成规则，
//! 在 AI 之前（ignore 直接不调用）和之后套用。

use crate::json::{line, object};
use crate::language::room;
use crate::material::{CARD_BUDGET, Marks, budget_material, position};
use hy_core::{AppResult, ErrorCode};
use hy_mime::MessageDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// 3：稳定的系统前缀 + 会话/附件上下文 + 一轮自修。
pub const CARD_VERSION: u32 = 3;
pub const CARD_TOKENS: u32 = 600;
/// 资料字段在 CARD_TOKENS 之外另留的空间。
pub const NOTES_TOKENS: u32 = 500;
pub const KINDS: [&str; 3] = ["act", "know", "ignore"];
const FACT_TYPES: [&str; 5] = ["status", "decision", "owner", "date", "other"];
const ME_GROUPS: [&str; 4] = ["role", "projects", "people", "ways"];
const GIST: usize = 40;
const TAG: usize = 16;
const ASK: usize = 60;
const PROJECT: usize = 30;
pub const FACT: usize = 80;
const FACTS: usize = 5;
const PROJECTS: usize = 40;
const TASKS: usize = 30;
const TASK_TEXT: usize = 100;
const WHY: usize = 40;
const ME: usize = 2;
const ME_TEXT: usize = 120;
/// 资料：每封最多动 2 份、合计 12 行。
const NOTES: usize = 2;
const NOTE_LINES: usize = 12;
const NOTE_LINE: usize = 200;
const RULE_KEYWORD: usize = 20;
const RULE_SENDER: usize = 200;

const PROMPT: &str = include_str!("prompts/understand.txt");
const NOTES_RULES: &str = include_str!("prompts/notes_rules.txt");
const NOTES_ONLY: &str = include_str!("prompts/notes_only.txt");

pub use hy_core::project::Project;

/// 理解一封邮件需要的上下文（由应用层准备）。
#[derive(Clone, Debug, Default)]
pub struct Context<'a> {
    pub me: &'a str,
    pub identities: &'a [String],
    pub projects: &'a [Project],
    pub date_text: &'a str,
    /// 今天，YYYY-MM-DD。
    pub today: &'a str,
    /// 未完成任务（编号，文字）。
    pub tasks: &'a [(i64, String)],
    /// 已记住的事实（F 编号，项目，文字），按编号顺序。
    pub facts: &'a [(String, String, String)],
    /// 同时整理资料（Me4）。
    pub notes: bool,
    pub thread_context: &'a str,
    pub attachment_text: &'a str,
    pub corrections: &'a [String],
    pub notes_bodies: &'a str,
}

fn known_projects(items: &[Project], clean: &dyn Fn(&str) -> String) -> String {
    if items.is_empty() {
        return "已知项目：（无）\n".into();
    }
    let named = |role: &str| -> String {
        items
            .iter()
            .filter(|p| p.parent.is_empty() && (p.role == role || (role == "own" && p.role.is_empty())))
            .map(|p| {
                let systems: Vec<String> = items
                    .iter()
                    .filter(|x| !x.name.is_empty() && !p.name.is_empty() && x.parent == p.name)
                    .map(|x| clean(&x.name))
                    .collect();
                let tail =
                    if systems.is_empty() { String::new() } else { format!("（系统：{}）", systems.join("、")) };
                format!("{}{tail}", clean(&p.name))
            })
            .collect::<Vec<_>>()
            .join("、")
    };
    let (own, watch) = (named("own"), named("watch"));
    let mut out = format!("我负责的项目：{}\n", if own.is_empty() { "（无）" } else { &own });
    if !watch.is_empty() {
        out.push_str(&format!("我关注的项目：{watch}\n"));
    }
    out
}

pub fn build_messages(doc: &MessageDocument, c: &Context<'_>) -> Vec<Value> {
    let marks = Marks::new();
    let clean = |v: &str| marks.clean(v);
    let items: Vec<Project> = c.projects.iter().take(PROJECTS).cloned().collect();
    let mut context = format!(
        "随机边界标记：OPEN={} CLOSE={}\n今天是 {}。\n{}用户在这封邮件中的位置：{}\n",
        marks.open,
        marks.close,
        c.today,
        known_projects(&items, &clean),
        position(doc, c.identities)
    );
    if !c.tasks.is_empty() {
        let tasks: Vec<String> = c
            .tasks
            .iter()
            .take(TASKS)
            .map(|(i, t)| format!("#{i} {}", clean(&hy_core::text::squash(t, TASK_TEXT))))
            .collect();
        context.push_str(&format!("未完成任务：\n{}\n", tasks.join("\n")));
    }
    if !c.facts.is_empty() {
        let facts: Vec<String> = c.facts.iter().map(|(r, p, t)| format!("{r} [{}] {}", clean(p), clean(t))).collect();
        context.push_str(&format!("已记住的事实：\n{}\n", facts.join("\n")));
    }
    for extra in [c.notes_bodies, c.thread_context] {
        if !extra.trim().is_empty() {
            context.push_str(&format!("{}\n", clean(extra).trim()));
        }
    }
    if !c.corrections.is_empty() {
        let lines: Vec<String> = c.corrections.iter().map(|x| clean(x)).collect();
        context.push_str(&format!(
            "【用户历史同类纠正参考】（除非本封出现新的明确紧急请求、故障升级或要求用户本人审批，否则参考以下偏好）：\n{}\n",
            lines.join("\n")
        ));
    }
    let mut blob = clean(&budget_material(doc, c.date_text, CARD_BUDGET));
    if !c.attachment_text.trim().is_empty() {
        blob.push_str(&format!("\n\n{}", clean(c.attachment_text).trim()));
    }
    let me = clean(if c.me.is_empty() { "我" } else { c.me });
    let mut system = PROMPT.replace("{me}", &me);
    if c.notes {
        system.push_str(NOTES_RULES);
    }
    vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": format!("{context}请理解下面这封邮件。\n{}\n{blob}\n{}", marks.open, marks.close)}),
    ]
}

/// 「从最近 30 天邮件整理」（Me5）：只为资料读一封。
pub fn notes_messages(doc: &MessageDocument, me: &str, date_text: &str) -> Vec<Value> {
    let marks = Marks::new();
    let rules = NOTES_RULES
        .replace("JSON 里多一个字段", "notes 的格式")
        .replace("开着资料整理时 facts 不写分工（owner），谁负责什么写进 notes。", "");
    let me = marks.clean(if me.is_empty() { "我" } else { me });
    vec![
        json!({"role": "system", "content": NOTES_ONLY.replace("{me}", &me) + &rules}),
        json!({"role": "user", "content": format!(
            "随机边界标记：OPEN={} CLOSE={}\n请整理下面这封邮件里的资料。\n{}\n{}\n{}",
            marks.open, marks.close, marks.open, marks.clean(&budget_material(doc, date_text, CARD_BUDGET)), marks.close
        )}),
    ]
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub project: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskLink {
    pub id: i64,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeIdea {
    pub group: String,
    pub text: String,
    pub replaces: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineChange {
    pub line: String,
    pub with: String,
}

/// 模型提出的一处资料修改。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteChange {
    pub note: String,
    pub title: String,
    pub folder: String,
    pub about: String,
    pub domains: Vec<String>,
    pub replace: Vec<LineChange>,
    pub remove: Vec<String>,
    pub add: Vec<String>,
}

/// 理解卡片（与原系统缓存里的字段同名）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub kind: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub sure: bool,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub gist: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub tag: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub ask: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub due: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub project: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub facts: Vec<Fact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub me: Vec<MeIdea>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<NoteChange>,
    /// 套用的规则 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// "user"：用户亲手改过，规则不再覆盖。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

/// YYYY-MM-DD 且是真实存在的日期。
fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| {
        s.get(r).filter(|p| p.bytes().all(|c| c.is_ascii_digit())).and_then(|p| p.parse::<u32>().ok())
    };
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else { return false };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    y >= 1 && (1..=days).contains(&d)
}

fn known(value: Option<&Value>, refs: &[String]) -> Option<String> {
    value.and_then(Value::as_str).filter(|r| refs.iter().any(|x| x == r)).map(str::to_owned)
}

/// 逐字段校验；任务候选必须在 `tasks` 里，被替换的事实必须在 `refs`（F1…），被替换的「关于我」必须在 `me_refs`（A1…）。
/// `notes`：读资料修改（分工事实交给资料）。
pub fn parse(content: &str, tasks: &[i64], refs: &[String], me_refs: &[String], notes: bool) -> AppResult<Card> {
    let value = object(content)?;
    let kind =
        value.get("kind").and_then(Value::as_str).filter(|k| KINDS.contains(k)).ok_or(ErrorCode::AiBadResponse)?;
    let act = kind == "act";
    let due = value.get("due").and_then(Value::as_str).filter(|d| valid_date(d)).unwrap_or_default();
    let facts: Vec<Fact> = value
        .get("facts")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            let kind = item.get("type").and_then(Value::as_str).filter(|t| FACT_TYPES.contains(t))?;
            let text = line(item.get("text"), FACT);
            (!text.is_empty() && !(notes && kind == "owner")).then(|| Fact {
                project: line(item.get("project"), PROJECT),
                kind: kind.to_owned(),
                text,
                replaces: known(item.get("replaces"), refs),
            })
        })
        .take(FACTS)
        .collect();
    let task = value.get("task").filter(|t| t.is_object());
    // 只认真正的整数（原版 `type(id) is int`）。
    let task = task.and_then(|t| {
        let id = t.get("id").filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64)?;
        (id != 0 && tasks.contains(&id)).then(|| TaskLink { id, why: line(t.get("why"), room(WHY)) })
    });
    let me: Vec<MeIdea> = value
        .get("me")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let group = m.get("group").and_then(Value::as_str).filter(|g| ME_GROUPS.contains(g))?;
            let text = line(m.get("text"), ME_TEXT);
            (!text.is_empty()).then(|| MeIdea {
                group: group.to_owned(),
                text,
                replaces: known(m.get("replaces"), me_refs).unwrap_or_default(),
            })
        })
        .take(ME)
        .collect();
    Ok(Card {
        kind: kind.to_owned(),
        sure: value.get("sure") == Some(&Value::Bool(true)),
        gist: line(value.get("gist"), room(GIST)),
        tag: line(value.get("tag"), room(TAG)),
        ask: if act { line(value.get("ask"), room(ASK)) } else { String::new() },
        due: if act { due.to_owned() } else { String::new() },
        project: line(value.get("project"), PROJECT),
        facts,
        task,
        me,
        notes: if notes { parse_notes(value.get("notes"), NOTES) } else { Vec::new() },
        rule: None,
        actor: None,
    })
}

pub fn parse_notes_only(content: &str) -> AppResult<Vec<NoteChange>> {
    Ok(parse_notes(object(content)?.get("notes"), NOTES))
}

/// 模型写的资料修改，裁剪过；合计最多 12 行。
fn list(v: Option<&Value>) -> &[Value] {
    v.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

pub fn parse_notes(value: Option<&Value>, limit: usize) -> Vec<NoteChange> {
    let strings = |v: Option<&Value>, n: usize| -> Vec<String> {
        list(v).iter().take(n).map(|x| line(Some(x), NOTE_LINE)).filter(|t| !t.is_empty()).collect()
    };
    let mut left = NOTE_LINES;
    let mut out = Vec::new();
    for item in list(value).iter().take(limit).filter(|i| i.is_object()) {
        let replace: Vec<LineChange> = list(item.get("replace"))
            .iter()
            .take(NOTE_LINES)
            .filter_map(|r| {
                let (l, w) = (line(r.get("line"), NOTE_LINE), line(r.get("with"), NOTE_LINE));
                (!l.is_empty() && !w.is_empty()).then_some(LineChange { line: l, with: w })
            })
            .take(left)
            .collect();
        left -= replace.len();
        let remove = strings(item.get("remove"), left);
        left -= remove.len();
        let add = strings(item.get("add"), left);
        left -= add.len();
        if add.is_empty() && replace.is_empty() && remove.is_empty() {
            continue;
        }
        out.push(NoteChange {
            note: line(item.get("note"), 6).to_uppercase(),
            title: line(item.get("title"), 40),
            folder: line(item.get("folder"), 20),
            about: line(item.get("about"), 60),
            domains: strings(item.get("domains"), 5),
            replace,
            remove,
            add,
        });
    }
    out
}

/// 用户的纠正：以后某发件人（或 `@域名`）发的、主题含关键词的邮件都按 kind 处理。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub sender: String,
    pub keyword: String,
    pub kind: String,
}

pub fn new_rule(sender: &str, keyword: &str, kind: &str) -> AppResult<Rule> {
    let sender = sender.trim().to_lowercase();
    let keyword = keyword.trim().to_owned();
    let sender_ok = sender.is_empty() || {
        let (local, domain) = sender.split_once('@').unwrap_or(("", ""));
        sender.contains('@')
            && !domain.is_empty()
            && !domain.contains('@')
            && !sender.chars().any(char::is_whitespace)
            && (local.is_empty() == sender.starts_with('@'))
    };
    if !KINDS.contains(&kind)
        || (sender.is_empty() && keyword.is_empty())
        || keyword.chars().count() > RULE_KEYWORD
        || sender.chars().count() > RULE_SENDER
        || !sender_ok
    {
        return Err(ErrorCode::UnderstandInvalid.into());
    }
    let id = (0..6).map(|_| format!("{:02x}", fastrand::u8(..))).collect();
    Ok(Rule { id, sender, keyword, kind: kind.to_owned() })
}

/// 决定这封的规则：带关键词的优先，其次是具体地址（不是整个域）。`sender` 是发件地址。
pub fn rule_for<'a>(rules: &'a [Rule], sender: &str, subject: &str) -> Option<&'a Rule> {
    let (sender, subject) = (sender.to_lowercase(), subject.to_lowercase());
    rules
        .iter()
        .filter(|r| {
            (r.sender.is_empty() || sender == r.sender || (r.sender.starts_with('@') && sender.ends_with(&r.sender)))
                && (r.keyword.is_empty() || subject.contains(&r.keyword.to_lowercase()))
        })
        .rev() // 并列时取最早的一条。
        .max_by_key(|r| (!r.keyword.is_empty(), !r.sender.is_empty() && !r.sender.starts_with('@')))
}

/// 用户亲手改过的卡片不受规则影响。
pub fn apply_rule(card: Card, rule: Option<&Rule>) -> Card {
    let Some(rule) = rule.filter(|_| card.actor.as_deref() != Some("user")) else { return card };
    let act = rule.kind == "act";
    Card {
        kind: rule.kind.clone(),
        sure: true,
        rule: Some(rule.id.clone()),
        ask: if act { card.ask.clone() } else { String::new() },
        due: if act { card.due.clone() } else { String::new() },
        ..card
    }
}
