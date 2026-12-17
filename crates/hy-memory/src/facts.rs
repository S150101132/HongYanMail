//! 工作事实（设计 5）：理解卡片里的事实并入按项目的工作记忆（原系统 `memory/merge.py`）。
//!
//! 只记用户清单里的项目（未完成任务的系统 + 手动添加的项目，含别名）。清单两级：项目和它的系统；
//! 说的是某个系统就记在系统下，说整个项目就记在项目下。模型说新事实替换某条（它看到的 F 编号之一）
//! 且新邮件不更旧时替换，旧的留作 superseded，历史能看出怎么变的。替换用户自己写的事实、或外部邮件
//! 替换同事邮件来的事实，只提议（pending）等用户决定（D5）。用户标过「不对」的永不回来。纯函数。

use hy_core::project::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

const ROLES: [&str; 2] = ["own", "watch"];
/// 给模型看的当前事实（最新的在前），让它说新事实替换哪条。
pub const PROMPT_FACTS: usize = 20;
const PROJECTS: usize = 60;
const KEY_ORDER: [&str; 5] = ["decision", "date", "owner", "status", "other"];

/// 事实的来源邮件。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub mid: String,
    #[serde(default, rename = "messageId", deserialize_with = "hy_core::stored::null_default")]
    pub message_id: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub subject: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub date: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub from: String,
    /// 公司内（同事）的邮件。
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub internal: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 一条事实。字段名与原数据相同。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub id: String,
    pub project: String,
    #[serde(rename = "type", default, deserialize_with = "hy_core::stored::null_default")]
    pub kind: String,
    pub text: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub date: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub sources: Vec<Source>,
    /// current / superseded / wrong / pending
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub state: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub replaces: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub actor: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub seq: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 时间线上的一条：事实和它替换掉的那条的文字。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub fact: Fact,
    pub was: String,
}

pub type Facts = BTreeMap<String, Fact>;

static LAST: Mutex<f64> = Mutex::new(0.0);

/// 递增（同一时钟刻内也递增）：事实写入的先后。
fn seq() -> f64 {
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *last = hy_core::id::unix_now().max(*last + 1e-6);
    *last
}

pub fn norm(value: &str) -> String {
    value.split_whitespace().collect::<String>().to_lowercase()
}

/// 用户的项目清单：手动添加或改过的（kv `projects`）+ 没有被手动项目覆盖的未完成任务的系统（用户自己的，所以是我负责）。
/// 只有一级 parent；系统跟随所属项目的角色。
pub fn project_list(manual: &[Project], systems: &[String]) -> Vec<Project> {
    let mut out: Vec<Project> = manual
        .iter()
        .filter(|p| !p.name.is_empty())
        .map(|p| Project {
            name: p.name.clone(),
            role: if ROLES.contains(&p.role.as_str()) { p.role.clone() } else { "watch".into() },
            aliases: p.aliases.clone(),
            parent: p.parent.clone(),
            source: if ["manual", "task"].contains(&p.source.as_str()) { p.source.clone() } else { "manual".into() },
        })
        .collect();
    let tops: HashSet<String> = out.iter().filter(|x| x.parent.is_empty()).map(|x| x.name.clone()).collect();
    for x in &mut out {
        if !tops.contains(&x.parent) || x.parent == x.name {
            x.parent.clear(); // 所属项目没了：自成一个项目。
        }
    }
    let roles: BTreeMap<String, String> =
        out.iter().filter(|x| x.parent.is_empty()).map(|x| (x.name.clone(), x.role.clone())).collect();
    for x in &mut out {
        if let Some(role) = roles.get(&x.parent) {
            x.role = role.clone();
        }
    }
    let mut covered: HashSet<String> =
        out.iter().flat_map(|p| std::iter::once(&p.name).chain(&p.aliases)).map(|n| norm(n)).collect();
    for system in systems {
        let key = norm(system);
        if !key.is_empty() && covered.insert(key) {
            out.push(Project { name: system.clone(), role: "own".into(), source: "task".into(), ..Project::default() });
        }
    }
    out.truncate(PROJECTS);
    out
}

/// 项目自己的名字和它的系统的名字（系统只有自己）。
pub fn family(name: &str, projects: &[Project]) -> HashSet<String> {
    std::iter::once(name.to_owned())
        .chain(projects.iter().filter(|p| p.parent == name).map(|p| p.name.clone()))
        .collect()
}

/// 名字所属的项目：它的 parent，或它自己。
pub fn top(name: &str, projects: &[Project]) -> String {
    projects
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.parent.as_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(name)
        .to_owned()
}

/// 模型或用户写的项目名在清单里的名字；不在清单里为空。
pub fn resolve(name: &str, projects: &[Project]) -> String {
    let key = norm(name);
    if key.is_empty() {
        return String::new();
    }
    projects
        .iter()
        .find(|p| std::iter::once(&p.name).chain(&p.aliases).any(|n| norm(n) == key))
        .map(|p| p.name.clone())
        .unwrap_or_default()
}

/// {"F1": 事实}：清单里的项目最新的当前事实，让模型说新事实替换哪条。
pub fn prompt_facts(facts: &Facts, projects: &[Project], limit: usize) -> BTreeMap<String, Fact> {
    let names: HashSet<&str> = projects.iter().map(|p| p.name.as_str()).collect();
    let mut live: Vec<&Fact> =
        facts.values().filter(|f| f.state == "current" && names.contains(f.project.as_str())).collect();
    live.sort_by(|a, b| b.seq.total_cmp(&a.seq));
    live.into_iter().take(limit).enumerate().map(|(i, f)| (format!("F{}", i + 1), f.clone())).collect()
}

pub fn new_fact(project: &str, kind: &str, text: &str, source: Option<&Source>, actor: &str, on_day: &str) -> Fact {
    let date = if on_day.is_empty() {
        source.map(|s| s.date.chars().take(10).collect()).unwrap_or_default()
    } else {
        on_day.to_owned()
    };
    Fact {
        id: format!("f-{}", hy_core::id::random_hex(6)),
        project: project.into(),
        kind: kind.into(),
        text: text.into(),
        date,
        sources: source.cloned().into_iter().collect(),
        state: "current".into(),
        actor: actor.into(),
        seq: seq(),
        ..Fact::default()
    }
}

/// 卡片里的一条事实。
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub project: String,
    pub kind: String,
    pub text: String,
    /// 替换的 F 编号。
    pub replaces: String,
}

/// 一封邮件的卡片事实要写的事实。refs：给模型看过的 `prompt_facts`。
pub fn merge(
    facts: &Facts,
    items: &[Item],
    source: &Source,
    refs: &BTreeMap<String, Fact>,
    projects: &[Project],
) -> Vec<Fact> {
    let mut out: Vec<Fact> = Vec::new();
    let put = |out: &mut Vec<Fact>, f: Fact| match out.iter_mut().find(|x| x.id == f.id) {
        Some(slot) => *slot = f,
        None => out.push(f),
    };
    for item in items {
        let project = resolve(&item.project, projects);
        if project.is_empty() {
            continue; // 只记用户的项目（5.2）。
        }
        let key = norm(&item.text);
        // 本次已写的版本优先（同一封邮件的两条同样事实不重复加来源）。
        let same: Vec<Fact> = facts
            .values()
            .filter(|f| !out.iter().any(|x| x.id == f.id))
            .chain(out.iter())
            .filter(|f| f.project == project && norm(&f.text) == key)
            .cloned()
            .collect();
        if same.iter().any(|f| f.state == "wrong") {
            continue;
        }
        if let Some(live) = same.iter().find(|f| f.state == "current" || f.state == "pending") {
            if live.sources.iter().all(|s| s.mid != source.mid) {
                let mut f = live.clone();
                f.sources.push(source.clone());
                let n = f.sources.len();
                f.sources.drain(..n.saturating_sub(10));
                put(&mut out, f);
            }
            continue;
        }
        let mut fact = new_fact(&project, &item.kind, &item.text, Some(source), "ai", "");
        let old =
            refs.get(&item.replaces).map(|o| out.iter().find(|x| x.id == o.id).cloned().unwrap_or_else(|| o.clone()));
        if let Some(old) = old.filter(|o| o.project == project && o.state == "current") {
            let colleague = old.sources.iter().any(|s| s.internal);
            if !fact.date.is_empty() && !old.date.is_empty() && fact.date < old.date {
                fact.state = "superseded".into(); // 后读到的更旧的邮件：只进历史。
                put(&mut out, fact);
                continue;
            }
            if old.actor == "user" || (colleague && !source.internal) {
                fact.state = "pending".into(); // 待确认：用户决定。
            } else {
                put(&mut out, Fact { state: "superseded".into(), ..old.clone() });
            }
            fact.replaces = old.id;
        }
        put(&mut out, fact);
    }
    out
}

/// 用户对一条事实的处理 → 要写的事实。wrong：这条不对；stale：已过时；edit：改成 text（用户的事实替换它）；
/// accept / reject：处理一条待确认的替换。
pub fn correct(facts: &Facts, fact_id: &str, action: &str, text: &str) -> Option<Vec<Fact>> {
    let fact = facts.get(fact_id)?;
    let with = |state: &str| Fact { state: state.into(), ..fact.clone() };
    match action {
        "wrong" => Some(vec![with("wrong")]),
        "stale" => Some(vec![with("superseded")]),
        "edit" => {
            let mut new = new_fact(&fact.project, &fact.kind, text, None, "user", &fact.date);
            new.replaces = fact.id.clone();
            new.sources = fact.sources.clone();
            Some(vec![with("superseded"), new])
        }
        "reject" if fact.state == "pending" => Some(vec![with("wrong")]),
        "accept" if fact.state == "pending" => {
            let mut out = vec![with("current")];
            if let Some(old) = facts.get(&fact.replaces).filter(|o| o.state == "current") {
                out.push(Fact { state: "superseded".into(), ..old.clone() });
            }
            Some(out)
        }
        _ => None,
    }
}

fn row(facts: &Facts, f: &Fact) -> Row {
    Row { fact: f.clone(), was: facts.get(&f.replaces).map(|o| o.text.clone()).unwrap_or_default() }
}

fn newest_first(a: &Fact, b: &Fact) -> std::cmp::Ordering {
    b.date.cmp(&a.date).then(b.seq.total_cmp(&a.seq))
}

/// 项目（含它的系统）除「不对」以外的所有事实，最新的在前；附上被替换的文字。
pub fn timeline(facts: &Facts, project: &str, projects: &[Project]) -> Vec<Row> {
    let names = family(project, projects);
    let mut rows: Vec<&Fact> = facts.values().filter(|f| names.contains(&f.project) && f.state != "wrong").collect();
    rows.sort_by(|a, b| newest_first(a, b));
    rows.into_iter().map(|f| row(facts, f)).collect()
}

/// 一周里一个项目的事实。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct WeekGroup {
    pub project: String,
    pub facts: Vec<Row>,
    /// 没有 AI 概要时先读的几条（编号）。
    pub key: Vec<String>,
}

/// 本周你需要知道的：按项目（系统的事实归到项目下），日期在 start..=end 的事实（新的或改了旧的）。
pub fn week(facts: &Facts, start: &str, end: &str, projects: &[Project]) -> Vec<WeekGroup> {
    let mut all: Vec<&Fact> = facts
        .values()
        .filter(|f| {
            (f.state == "current" || f.state == "superseded") && start <= f.date.as_str() && f.date.as_str() <= end
        })
        .collect();
    all.sort_by(|a, b| newest_first(a, b));
    let mut groups: Vec<WeekGroup> = Vec::new();
    for f in all {
        let project = top(&f.project, projects);
        match groups.iter_mut().find(|g| g.project == project) {
            Some(g) => g.facts.push(row(facts, f)),
            None => groups.push(WeekGroup { project, facts: vec![row(facts, f)], key: Vec::new() }),
        }
    }
    for g in &mut groups {
        g.key = key_facts(&g.facts, 3);
    }
    let latest = |g: &WeekGroup| g.facts.iter().map(|r| r.fact.seq).fold(f64::MIN, f64::max);
    groups.sort_by(|a, b| latest(b).total_cmp(&latest(a)));
    groups
}

/// 没有 AI 概要时一个项目一周里先读的几条：当前的（同周没被替换）、决定和日期先于进展，最新的在前。
pub fn key_facts(rows: &[Row], count: usize) -> Vec<String> {
    let rank = |f: &Fact| KEY_ORDER.iter().position(|k| *k == f.kind).unwrap_or(KEY_ORDER.len());
    let mut current: Vec<&Fact> = rows.iter().map(|r| &r.fact).filter(|f| f.state == "current").collect();
    current.sort_by_key(|f| rank(f)); // 稳定排序：rows 已是最新的在前。
    current.into_iter().take(count).map(|f| f.id.clone()).collect()
}

/// memory_search：项目（含系统）里文字包含每个词的事实；不要 history 时只要当前的。
pub fn search(facts: &Facts, project: &str, text: &str, history: bool, projects: &[Project]) -> Vec<Fact> {
    let words: Vec<String> = text.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
    let names = (!project.is_empty()).then(|| family(project, projects));
    let mut rows: Vec<Fact> = facts
        .values()
        .filter(|f| f.state != "wrong" && (history || f.state == "current"))
        .filter(|f| names.as_ref().is_none_or(|n| n.contains(&f.project)))
        .filter(|f| {
            let hay = norm(&f.text) + &norm(&f.project);
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .cloned()
        .collect();
    rows.sort_by(newest_first);
    rows
}
