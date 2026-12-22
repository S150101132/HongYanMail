//! 演进图环节的 AI 标题（原系统 `tasks/story.py` 的 AI 部分）。环节本身由 hy-tasks `story` 生成，
//! 这里只拿（编号，日期，文字），返回与 hy-tasks `story::Title` 同形的名字。

use crate::language::room;
use hy_core::AppResult;
use serde_json::{Map, Value, json};

const PROMPT: &str = include_str!("prompts/story.txt");
pub const KINDS: [&str; 11] =
    ["start", "analysis", "contact", "wait", "blocked", "progress", "done", "cancel", "reopen", "change", "mail"];
/// 旧提示词起的标题会重新起。
pub const TITLE_VERSION: i64 = 2;
/// 一次最多起名的环节数。
pub const BATCH: usize = 40;
/// 起标题一次的回答上限。
pub const TITLE_TOKENS: u32 = 1500;

/// 任务的（内容，系统，状态）和环节 [(编号, 日期, 文字)]（最新的在前）。
pub fn title_messages(task: (&str, &str, &str), steps: &[(String, String, String)]) -> Vec<Value> {
    let take = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let items: Vec<Value> = steps
        .iter()
        .take(BATCH)
        .map(|(id, date, text)| json!({"id": id, "date": date, "text": take(text, 400)}))
        .collect();
    let head = json!({"task": take(task.0, 200), "system": task.1, "status": task.2});
    vec![
        json!({"role": "system", "content": PROMPT.trim_end()}),
        json!({"role": "user", "content": hy_core::stored::python_json(&json!({"任务": head, "环节": items}), false)}),
    ]
}

/// 模型回答 → {环节编号: {title, summary, kind, ai, v}}；不认识的编号、没有标题的项丢掉。
pub fn parse_titles(content: &str, keys: &[String]) -> AppResult<Map<String, Value>> {
    let value = crate::json::object(content)?;
    let items = value.get("items").ok_or_else(|| hy_core::AppError::new(hy_core::ErrorCode::AiBadResponse))?;
    let mut found = Map::new();
    for item in items.as_array().into_iter().flatten() {
        let Some(id) = item.get("id").and_then(Value::as_str).filter(|id| keys.iter().any(|k| k == id)) else {
            continue;
        };
        let text = |k: &str, n: usize| {
            item.get(k).and_then(Value::as_str).unwrap_or_default().trim().chars().take(n).collect::<String>()
        };
        let (title, summary) = (text("title", room(16)), text("summary", room(60)));
        if title.is_empty() {
            continue;
        }
        let kind = item.get("kind").and_then(Value::as_str).filter(|k| KINDS.contains(k)).unwrap_or("progress");
        found.insert(
            id.to_owned(),
            json!({"title": title, "summary": summary, "kind": kind, "ai": true, "v": TITLE_VERSION}),
        );
    }
    Ok(found)
}
