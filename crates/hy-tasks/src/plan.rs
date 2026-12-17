//! 任务关系（P1，原系统 `tasks/plan.py`）：上级 / 子任务、前置 / 后续。
//!
//! 关系写在任务自己的「阻塞与依赖」里，与人手写和任务助手写的一样：「依赖 #12」「前置 #12」是前置任务，
//! 「上级 #8」「属于 #8」「父任务 #8」是上级。所以关系都在工作簿已有的列里（两边无损），人也读得懂。纯函数。
//! 编号只认 ASCII 数字（原系统也认全角数字，任务表里没有这种写法）。

use crate::rules::{CANCELED, DONE, Task};
use hy_core::{AppError, AppResult, ErrorCode};
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

static DEP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:依赖|前置|等待|先完成)\s*[:：]?\s*((?:#\s*[0-9]{1,5}\s*[、,，和及/]?\s*)+)")
        .unwrap_or_else(|_| unreachable!())
});
static PARENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:上级|属于|父任务|母任务)\s*[:：]?\s*#\s*([0-9]{1,5})").unwrap_or_else(|_| unreachable!())
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#\s*([0-9]{1,5})").unwrap_or_else(|_| unreachable!()));

pub type Tasks = BTreeMap<i64, Task>;

/// 一个任务的阻塞与依赖里写的（上级，前置任务）。
pub fn links(task: &Task) -> (Option<i64>, Vec<i64>) {
    let text = &task.blockers;
    let mut deps: Vec<i64> = Vec::new();
    for group in DEP.captures_iter(text) {
        for n in NUMBER.captures_iter(&group[1]).filter_map(|c| c[1].parse::<i64>().ok()) {
            if !deps.contains(&n) {
                deps.push(n);
            }
        }
    }
    let parent = PARENT.captures(text).and_then(|c| c[1].parse::<i64>().ok()).filter(|p| *p != task.id);
    (parent, deps.into_iter().filter(|d| *d != task.id).collect())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Relation {
    pub parent: Option<i64>,
    pub children: Vec<i64>,
    pub deps: Vec<i64>,
    pub next: Vec<i64>,
    /// 指不到任务的编号（显示，不跟随）。
    pub missing: Vec<i64>,
}

pub fn relations(tasks: &Tasks) -> BTreeMap<i64, Relation> {
    let mut out: BTreeMap<i64, Relation> = tasks.keys().map(|id| (*id, Relation::default())).collect();
    for (id, task) in tasks {
        let (parent, deps) = links(task);
        if let Some(p) = parent {
            if tasks.contains_key(&p) {
                out.entry(*id).or_default().parent = Some(p);
                out.entry(p).or_default().children.push(*id);
            } else {
                out.entry(*id).or_default().missing.push(p);
            }
        }
        for d in deps {
            if tasks.contains_key(&d) {
                out.entry(*id).or_default().deps.push(d);
                out.entry(d).or_default().next.push(*id);
            } else {
                out.entry(*id).or_default().missing.push(d);
            }
        }
    }
    out
}

/// 这段阻塞与依赖会不会成环（任务在自己上面或前面）？
pub fn cycle(tasks: &Tasks, id: i64, blockers: &str) -> bool {
    let mut trial = tasks.clone();
    let mut me = tasks.get(&id).cloned().unwrap_or_else(|| Task::blank(id));
    me.id = id;
    me.blockers = blockers.to_owned();
    trial.insert(id, me);
    let rel = relations(&trial);
    for parent_edge in [true, false] {
        let (mut seen, mut todo) = (BTreeSet::new(), vec![id]);
        while let Some(current) = todo.pop() {
            let r = &rel[&current];
            let following: Vec<i64> = if parent_edge { r.parent.into_iter().collect() } else { r.deps.clone() };
            for n in following {
                if n == id {
                    return true;
                }
                if seen.insert(n) {
                    todo.push(n);
                }
            }
        }
    }
    false
}

pub fn check(tasks: &Tasks, id: i64, blockers: &str) -> AppResult<()> {
    if cycle(tasks, id, blockers) { Err(AppError::new(ErrorCode::TaskRelationCycle)) } else { Ok(()) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Rollup {
    pub done: usize,
    pub total: usize,
}

/// 上级任务的进度：所有层级的子任务（取消的不算）。
pub fn rollup(tasks: &Tasks, rel: &BTreeMap<i64, Relation>, id: i64) -> Rollup {
    let (mut seen, mut todo, mut out) = (BTreeSet::new(), rel[&id].children.clone(), Rollup::default());
    while let Some(child) = todo.pop() {
        if !seen.insert(child) {
            continue;
        }
        todo.extend(rel[&child].children.iter().copied());
        let status = tasks[&child].status.as_str();
        if status != CANCELED {
            out.total += 1;
            out.done += usize::from(status == DONE);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Brief {
    pub id: i64,
    pub content: String,
    pub status: String,
}

fn brief(tasks: &Tasks, id: i64) -> Brief {
    let t = &tasks[&id];
    Brief { id, content: t.content.chars().take(60).collect(), status: t.status.clone() }
}

/// 详情页的「关系」。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct View {
    pub parent: Option<Brief>,
    pub children: Vec<Brief>,
    pub deps: Vec<Brief>,
    pub next: Vec<Brief>,
    pub missing: Vec<i64>,
    pub rollup: Option<Rollup>,
    pub waiting: Vec<i64>,
}

pub fn view(tasks: &Tasks, id: i64) -> Option<View> {
    let all = relations(tasks);
    let rel = all.get(&id)?;
    let sorted = |v: &[i64]| {
        let mut v = v.to_vec();
        v.sort_unstable();
        v.into_iter().map(|i| brief(tasks, i)).collect()
    };
    Some(View {
        parent: rel.parent.map(|p| brief(tasks, p)),
        children: sorted(&rel.children),
        deps: rel.deps.iter().map(|i| brief(tasks, *i)).collect(),
        next: sorted(&rel.next),
        missing: rel.missing.clone(),
        rollup: (!rel.children.is_empty()).then(|| rollup(tasks, &all, id)),
        waiting: rel.deps.iter().copied().filter(|i| tasks[i].status != DONE).collect(),
    })
}

/// finished（刚完成的任务）之后：前置任务都已完成的受阻任务（编号，内容）。
pub fn unblocked(tasks: &Tasks, finished: &[i64]) -> Vec<(i64, String)> {
    let rel = relations(tasks);
    let candidates: BTreeSet<i64> =
        finished.iter().filter_map(|f| rel.get(f)).flat_map(|r| r.next.iter().copied()).collect();
    candidates
        .into_iter()
        .filter(|id| tasks[id].status == "受阻" && rel[id].deps.iter().all(|d| tasks[d].status == DONE))
        .map(|id| (id, tasks[&id].content.chars().take(60).collect()))
        .collect()
}
