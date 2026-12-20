//! 周报的 AI 部分（原系统 `tasks/report.py`）：写本周日总结和下周计划的提示，以及把模型常写坏的 JSON 修好再解析。
//! 材料（这一周的任务记录、未完成任务、计划、邮件）由应用层用 hy-tasks 的 `report::gather` 等组好。

use crate::material::Marks;
use hy_core::stored::python_json;
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value, json};

const SYSTEM: &str = include_str!("prompts/week_report.txt");
const SUMMARY: &str = include_str!("prompts/week_summary.txt");
const PLAN: &str = include_str!("prompts/week_plan.txt");
pub const TOKENS: u32 = 5000;
const SLOTS: [&str; 3] = ["morning", "afternoon", "evening"];
const WEEKDAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

/// 写哪一部分：本周日总结，或下周计划。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Summary,
    Plan,
}

pub fn messages(part: Part, material: &Value) -> Vec<Value> {
    let marks = Marks::new();
    let data = marks.clean(&python_json(material, false));
    let rules = SYSTEM.replace("{open}", &marks.open).replace("{close}", &marks.close);
    let task = match part {
        Part::Summary => SUMMARY,
        Part::Plan => PLAN,
    };
    vec![
        json!({"role": "system", "content": format!("{rules}\n{task}")}),
        json!({"role": "user", "content": format!("{}\n{data}\n{}", marks.open, marks.close)}),
    ]
}

/// 差不多是 JSON 的修成能读的：字符串里不结束它的 "（后面第一个非空白字符不是 , : ] }）转义，去掉尾随逗号，
/// 补齐缺的或配错的 ] }。真机见过：7 天日总结约 1000 字，以 } 而不是 ]} 结尾。
pub fn repair(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (mut out, mut stack, mut inside, mut nested, mut i) = (String::new(), Vec::new(), false, false, 0);
    let rest_first = |from: usize| chars[from..].iter().find(|c| !c.is_whitespace()).copied();
    while i < chars.len() {
        let c = chars[i];
        if inside {
            if c == '\\' {
                out.extend(&chars[i..(i + 2).min(chars.len())]);
                i += 2;
                continue;
            }
            if c == '"' {
                let next = rest_first(i + 1);
                if nested {
                    // 关上里面的一对引号，如 "表A", "表B"：从不结束字符串。
                    nested = false;
                    out.push_str("\\\"");
                } else if next.is_none_or(|n| ",:]}".contains(n)) {
                    inside = false;
                    out.push('"');
                } else {
                    nested = true;
                    out.push_str("\\\"");
                }
            } else {
                out.push(c);
            }
        } else if c == '"' {
            (inside, nested) = (true, false);
            out.push(c);
        } else if c == '{' || c == '[' {
            stack.push(if c == '{' { '}' } else { ']' });
            out.push(c);
        } else if c == '}' || c == ']' {
            if stack.contains(&c) {
                while let Some(top) = stack.pop() {
                    out.push(top);
                    if top == c {
                        break;
                    }
                }
            }
        } else if c == ',' && matches!(rest_first(i + 1), Some(']' | '}')) {
        } else {
            out.push(c);
        }
        i += 1;
    }
    if !inside {
        while let Some(top) = stack.pop() {
            out.push(top);
        }
    }
    out
}

/// 字符串里的原始控制字符转义（原系统 json.loads(strict=False) 接受字符串里的换行等）。
fn loosen(text: &str) -> String {
    let (mut out, mut inside, mut escaped) = (String::new(), false, false);
    for c in text.chars() {
        if inside && !escaped && (c as u32) < 0x20 {
            out.push_str(&format!("\\u{:04x}", c as u32));
            continue;
        }
        if inside && c == '\\' && !escaped {
            escaped = true;
        } else {
            if c == '"' && !escaped {
                inside = !inside;
            }
            escaped = false;
        }
        out.push(c);
    }
    out
}

fn span(content: &str) -> &str {
    match (content.find('{'), content.rfind('}')) {
        (Some(start), Some(end)) if end >= start => &content[start..=end],
        _ => "",
    }
}

/// 回答里的 JSON 对象，修好模型常犯的错；修不好就是 AI_BAD_RESPONSE。
pub fn load(content: &str) -> AppResult<Map<String, Value>> {
    let bad = || AppError::new(ErrorCode::AiBadResponse);
    if !content.contains('{') {
        return Err(bad());
    }
    let text = span(content);
    [text.to_owned(), repair(text)]
        .iter()
        .find_map(|attempt| serde_json::from_str::<Value>(&loosen(attempt)).ok().and_then(|v| v.as_object().cloned()))
        .ok_or_else(bad)
}

/// 每格都要有；多出的天、条目和字截掉。Summary → {"days": [7 段]}；Plan → {"plan": [7 天 × 3 个时段]}。
pub fn parse(part: Part, content: &str) -> AppResult<Value> {
    let bad = || AppError::new(ErrorCode::AiBadResponse);
    let value = load(content)?;
    let mut days = value.get("days").filter(|d| !d.is_null()).cloned();
    if days.is_none() {
        // 别的键名，如 {"summary": [...]}：唯一的那个列表或对象。
        let found: Vec<&Value> = value.values().filter(|v| v.is_array() || v.is_object()).collect();
        days = if let [only] = found.as_slice() { Some((*only).clone()) } else { None };
    }
    if let Some(Value::Object(map)) = &days {
        // {"周一": …} 而不是列表；日期或英文键：按顺序。
        let named: Vec<Value> = WEEKDAYS
            .iter()
            .map(|name| map.iter().find(|(k, _)| k.starts_with(name)).map_or(Value::Null, |(_, v)| v.clone()))
            .collect();
        days = Some(if named.iter().any(|v| !v.is_null()) {
            Value::Array(named)
        } else {
            Value::Array(map.values().cloned().collect())
        });
    }
    let rows = |items: Option<&Value>, minimum: usize, limit: usize| -> AppResult<Vec<Value>> {
        let list = items.and_then(Value::as_array).filter(|l| l.len() >= minimum).ok_or_else(bad)?;
        Ok(list.iter().take(limit).cloned().collect())
    };
    let cut = |s: &str, n: usize| s.trim().chars().take(n).collect::<String>();
    match part {
        Part::Summary => {
            // 一天可能是 {"day": "周一", "summary": "…"}：取最长的文字。写得少或部分空的周保留写了的（用户补），全空才失败。
            let text = |day: &Value| match day {
                Value::Object(m) => m
                    .values()
                    .filter_map(Value::as_str)
                    .fold("", |best, s| if s.chars().count() > best.chars().count() { s } else { best })
                    .to_owned(),
                Value::String(s) => s.clone(),
                _ => String::new(),
            };
            let mut texts: Vec<String> = rows(days.as_ref(), 1, 7)?.iter().map(|d| cut(&text(d), 260)).collect();
            if texts.iter().all(String::is_empty) {
                return Err(bad());
            }
            texts.resize(7, String::new());
            Ok(json!({"days": texts}))
        }
        Part::Plan => {
            let days = rows(days.as_ref(), 7, 7)?;
            let plan = days
                .iter()
                .map(|day| {
                    let day = day.as_object().ok_or_else(bad)?;
                    let mut row = Map::new();
                    for s in SLOTS {
                        let items = rows(day.get(s), 1, 3)?
                            .iter()
                            .map(|item| {
                                item.as_str().filter(|t| !t.trim().is_empty()).map(|t| cut(t, 100)).ok_or_else(bad)
                            })
                            .collect::<AppResult<Vec<_>>>()?;
                        row.insert(s.into(), json!(items));
                    }
                    Ok(Value::Object(row))
                })
                .collect::<AppResult<Vec<_>>>()?;
            Ok(json!({"plan": plan}))
        }
    }
}

/// 回答为什么失败，写本机日志用：长度、类型和数量，从不含文字。
pub fn shape(content: &str) -> String {
    let tail = if content.trim_end().ends_with('}') { "ends with }" } else { "cut off?" };
    let chars = content.chars().count();
    let Ok(value) = load(content) else {
        let repaired = repair(span(content));
        let why = match serde_json::from_str::<Value>(&loosen(&repaired)) {
            Ok(_) => "not an object".to_owned(),
            Err(e) => format!("{:?} at {}:{}/{}", e.classify(), e.line(), e.column(), repaired.chars().count()),
        };
        return format!("not JSON ({why}), {chars} chars, {tail}");
    };
    let days = value.get("days");
    let kind = match days {
        None => "missing",
        Some(Value::Array(_)) => "list",
        Some(Value::Object(_)) => "dict",
        Some(Value::String(_)) => "str",
        Some(Value::Null) => "NoneType",
        Some(Value::Bool(_)) => "bool",
        Some(Value::Number(n)) => {
            if n.is_f64() {
                "float"
            } else {
                "int"
            }
        }
    };
    let count = match days {
        Some(Value::Array(a)) => a.len(),
        Some(Value::Object(m)) => m.len(),
        _ => 0,
    };
    let empty = days.and_then(Value::as_array).map_or(0, |a| {
        a.iter().filter(|d| !(d.as_str().is_some_and(|s| !s.trim().is_empty()) || d.is_object())).count()
    });
    format!("{chars} chars, {} keys, days {kind}[{count}], {empty} empty, {tail}", value.len())
}
