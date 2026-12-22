//! 「本周你需要知道的」：一周里各项目的事实 → 每个项目一句话和几条要点。
//!
//! 事实是模型从邮件里提取的，同样不可信：放在随机边界之间。所有项目一次调用；应用层把模型写的项目名映射回自己的。

use crate::json::object;
use crate::language::room;
use crate::material::Marks;
use hy_core::{AppResult, ErrorCode};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const WEEK_TOKENS: u32 = 1500;
/// 每个项目：最新的当前事实，每条截短。
const PROJECT_FACTS: usize = 40;
const FACT_CHARS: usize = 120;
const BRIEF_CHARS: usize = 80;
const POINT_CHARS: usize = 60;
const POINTS: usize = 3;
const PROMPT: &str = include_str!("prompts/weekly.txt");

fn type_name(kind: &str) -> &'static str {
    match kind {
        "status" => "进展",
        "decision" => "决定",
        "owner" => "分工",
        "date" => "日期",
        _ => "其他",
    }
}

/// 压缩空白；超长截到 `limit - 1` 个字再加省略号。
fn clip(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    let mut short: String = text.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// 一周的一条事实（工作记忆）。
#[derive(Clone, Debug, Default)]
pub struct WeekFact {
    pub project: String,
    pub kind: String,
    pub text: String,
    pub date: String,
    /// "current" 才交给模型。
    pub state: String,
    /// 被它取代的旧说法。
    pub was: String,
}

/// 一个项目的事实，最新的在前。
#[derive(Clone, Debug, Default)]
pub struct WeekGroup {
    pub project: String,
    pub facts: Vec<WeekFact>,
}

pub fn build_messages(groups: &[WeekGroup], start: &str, end: &str) -> Vec<Value> {
    let marks = Marks::new();
    let parts: Vec<String> = groups
        .iter()
        .map(|g| {
            let rows: Vec<&WeekFact> = g.facts.iter().filter(|f| f.state == "current").take(PROJECT_FACTS).collect();
            let mut lines =
                vec![format!("项目：{}（本周 {} 条，下面是其中最新的 {} 条）", g.project, g.facts.len(), rows.len())];
            for f in rows {
                let system = if f.project == g.project { String::new() } else { format!("[{}] ", f.project) };
                let was = if f.was.is_empty() {
                    String::new()
                } else {
                    format!("（之前：{}）", clip(&f.was, FACT_CHARS / 2))
                };
                lines.push(format!("- {} {}：{system}{}{was}", f.date, type_name(&f.kind), clip(&f.text, FACT_CHARS)));
            }
            lines.join("\n")
        })
        .collect();
    let material = marks.clean(&parts.join("\n\n"));
    vec![
        json!({"role": "system", "content": PROMPT.replace("{open}", &marks.open).replace("{close}", &marks.close)}),
        json!({"role": "user", "content": format!("请概括 {start} 至 {end} 这一周。\n{}\n{material}\n{}", marks.open, marks.close)}),
    ]
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Brief {
    pub brief: String,
    pub points: Vec<String>,
}

/// → {项目: 概要}，只留问到的项目（名字不分大小写对回去）。
pub fn parse(content: &str, projects: &[String]) -> AppResult<BTreeMap<String, Brief>> {
    let value = object(content)?;
    let rows = value.get("projects").and_then(Value::as_array).ok_or(ErrorCode::AiBadResponse)?;
    let mut result = BTreeMap::new();
    for row in rows {
        let asked = row.get("project").map(|p| match p {
            Value::String(s) => s.trim().to_lowercase(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        });
        let Some(name) = asked.and_then(|a| projects.iter().find(|p| p.to_lowercase() == a)) else { continue };
        if result.contains_key(name) {
            continue;
        }
        let points: Vec<String> = match row.get("points") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        let brief = clip(row.get("brief").and_then(Value::as_str).unwrap_or_default(), room(BRIEF_CHARS));
        let points: Vec<String> =
            points.iter().map(|p| clip(p, room(POINT_CHARS))).filter(|p| !p.is_empty()).take(POINTS).collect();
        if !brief.is_empty() || !points.is_empty() {
            result.insert(name.clone(), Brief { brief, points });
        }
    }
    Ok(result)
}
