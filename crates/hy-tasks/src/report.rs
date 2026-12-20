//! 周报的任务部分（原系统 `tasks/report.py`）：本 ISO 周的日总结和下周计划条目以纯文本保存；
//! 给 AI 的材料是这一周发生的事和全部未完成任务。提示词和回答解析在 hy-ai（`week_report`）。

use crate::rules::{CANCELED, DONE, OPEN_STATUSES, Task};
use crate::story::{Event, undone_seqs, visible_lines};
use chrono::{Datelike, Duration, NaiveDate};
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const SLOTS: [&str; 3] = ["morning", "afternoon", "evening"];

/// （周一，周日，ISO 年，ISO 周），按电脑所在地的日期。
pub fn week_of(today: &str) -> Option<(String, String, i32, u32)> {
    let day = NaiveDate::parse_from_str(today, "%Y-%m-%d").ok()?;
    let (iso, weekday) = (day.iso_week(), i64::from(day.weekday().number_from_monday()));
    let show = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
    Some((show(day - Duration::days(weekday - 1)), show(day + Duration::days(7 - weekday)), iso.year(), iso.week()))
}

pub fn week_key(year: i32, week: u32) -> String {
    format!("{year:04}-W{week:02}")
}

pub fn empty() -> Value {
    let day: Map<String, Value> = SLOTS.iter().map(|s| ((*s).to_owned(), json!([]))).collect();
    json!({"days": vec![""; 7], "plan": vec![Value::Object(day); 7], "pastedPlan": ""})
}

fn slot<'a>(day: &'a Value, s: &str) -> Vec<&'a str> {
    day.get(s).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
}

/// 每天显示的：昨天新加的条目，再接今天的；周一从头开始。没有条目时 None。
pub fn expand_plan(plan: &[Value]) -> Option<Vec<Value>> {
    let new: Vec<BTreeMap<&str, Vec<&str>>> = plan
        .iter()
        .map(|day| {
            SLOTS.iter().map(|s| (*s, slot(day, s).into_iter().filter(|t| !t.trim().is_empty()).collect())).collect()
        })
        .collect();
    if new.iter().all(|day| day.values().all(Vec::is_empty)) {
        return None;
    }
    Some(
        new.iter()
            .enumerate()
            .map(|(i, day)| {
                let row: Map<String, Value> = SLOTS
                    .iter()
                    .map(|s| {
                        let carried = if i > 0 { new[i - 1][s].clone() } else { Vec::new() };
                        ((*s).to_owned(), json!(carried.into_iter().chain(day[s].iter().copied()).collect::<Vec<_>>()))
                    })
                    .collect();
                Value::Object(row)
            })
            .collect(),
    )
}

fn clip(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        value.to_owned()
    } else {
        format!("{}…", value.chars().take(limit).collect::<String>())
    }
}

/// 全部未完成任务的状态、截止、最新进展、下一步和阻塞（按编号）。
pub fn unfinished(tasks: &[Task]) -> Vec<Value> {
    let mut open: Vec<&Task> = tasks.iter().filter(|t| OPEN_STATUSES.contains(&t.status.as_str())).collect();
    open.sort_by_key(|t| t.id);
    open.iter()
        .map(|t| {
            json!({"id": t.id, "system": t.system, "content": clip(&t.content, 200), "status": t.status, "due": clip(t.due.shown(), 20),
                "latest": clip(&t.latest, 200), "next": clip(&t.next, 200), "blockers": clip(&t.blockers, 200)})
        })
        .collect()
}

/// start 到 end 之间发生的事（日期在其中的历史行和变更），和全部未完成任务。撤销了的修改和「撤销」行不算，与演进图相同。
pub fn gather(tasks: &[Task], events: &[Event], start: &str, end: &str) -> Value {
    let task_of = |e: &Value| e.get("task").and_then(Value::as_i64).unwrap_or(0);
    let mut of_task: BTreeMap<i64, Vec<Event>> = BTreeMap::new();
    for item in events {
        of_task.entry(task_of(&item.2)).or_default().push(item.clone());
    }
    let skip = undone_seqs(events);
    let mut by_task: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
    for (seq, review, e) in events {
        let (kind, date) = (
            e.get("kind").and_then(Value::as_str).unwrap_or_default(),
            e.get("date").and_then(Value::as_str).unwrap_or_default(),
        );
        if review == "confirmed"
            && !skip.contains(seq)
            && matches!(kind, "created" | "completed" | "canceled" | "reopened")
            && start <= date
            && date <= end
        {
            by_task.entry(task_of(e)).or_default().push(json!({"date": date, "kind": kind}));
        }
    }
    let mut sorted: Vec<&Task> = tasks.iter().collect();
    sorted.sort_by_key(|t| t.id);
    let mut active = Vec::new();
    for task in sorted {
        let mine = of_task.get(&task.id).map(Vec::as_slice).unwrap_or_default();
        let steps: Vec<Value> = visible_lines(&task.history, mine)
            .into_iter()
            .filter(|(_, (d, _, _))| !d.is_empty() && start <= d.as_str() && d.as_str() <= end)
            .map(|(_, (d, t, _))| json!({"date": d, "text": clip(&t, 400)}))
            .collect();
        let changes = by_task.get(&task.id).cloned().unwrap_or_default();
        let end_day = task.end.as_day();
        let finished =
            (task.status == DONE || task.status == CANCELED) && end_day.is_some_and(|d| start <= d && d <= end);
        if !steps.is_empty() || !changes.is_empty() || finished {
            active.push(
                json!({"id": task.id, "system": task.system, "content": clip(&task.content, 200), "status": task.status,
                "end": if finished { task.end.shown() } else { "" }, "records": steps, "changes": changes}),
            );
        }
    }
    json!({"from": start, "to": end, "active": active, "unfinished": unfinished(tasks)})
}

/// 保存前检查用户改过的内容，文字原样保留。
pub fn edits(record: &Value) -> AppResult<Value> {
    let texts = |items: Option<&Value>, counts: &[usize]| {
        items.and_then(Value::as_array).is_some_and(|a| {
            counts.contains(&a.len()) && a.iter().all(|t| t.as_str().is_some_and(|s| s.chars().count() <= 2000))
        })
    };
    let (days, plan, pasted) = (
        record.get("days"),
        record.get("plan").and_then(Value::as_array),
        record.get("pastedPlan").and_then(Value::as_str),
    );
    let ok = texts(days, &[7])
        && pasted.is_some_and(|p| p.chars().count() <= 50_000)
        && plan.is_some_and(|p| {
            p.len() == 7
                && p.iter().all(|day| day.is_object() && SLOTS.iter().all(|s| texts(day.get(*s), &[0, 1, 2, 3])))
        });
    if !ok {
        return Err(AppError::new(ErrorCode::WeeklyInvalid));
    }
    let plan: Vec<Value> = plan
        .into_iter()
        .flatten()
        .map(|day| Value::Object(SLOTS.iter().map(|s| ((*s).to_owned(), day[*s].clone())).collect()))
        .collect();
    Ok(json!({"days": days, "plan": plan, "pastedPlan": pasted}))
}
