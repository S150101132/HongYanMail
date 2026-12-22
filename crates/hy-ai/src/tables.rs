//! AI 优化表格（T2）：AI 读页面自己对每张表的分析（每行的角色和类型签名、每列的类型、关键行的原文），
//! 只回答分析可能错的地方：表头范围、分组、合计、注释、列类型、表的用途、关键列。排版由页面做；
//! 模型不写 HTML，单元格文字一个字都不改。答案按分析内容缓存，同一张表得到同样的排版。

use crate::json::object;
use crate::material::Marks;
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const TABLES: usize = 5;
const ROWS: i64 = 2000;
const COLS: i64 = 30;
const SAMPLE: usize = 300;
const CELL: usize = 40;
pub const TABLE_TOKENS: u32 = 1200;
/// 页面分析和本提示的版本：缓存键的一部分。
const VERSION: u32 = 1;
/// 每次调用的材料字符数。
const MATERIAL: usize = 14000;
const ROLES: [&str; 8] = ["title", "head", "group", "data", "subtotal", "total", "note", "blank"];
const TYPES: [&str; 14] = [
    "number", "money", "percent", "quantity", "date", "time", "datetime", "index", "id", "status", "text", "longtext",
    "mixed", "empty",
];
const THEMES: [&str; 3] = ["business", "compact", "report"];
const PURPOSES: [(&str, &str, &str); 6] = [
    ("expense", "费用表", "expenses"),
    ("statistics", "统计表", "statistics"),
    ("tracking", "跟踪表", "tracking"),
    ("parameters", "参数表", "parameters"),
    ("list", "清单", "list"),
    ("other", "", ""),
];
const PROMPT: &str = include_str!("prompts/tables.txt");

fn invalid() -> AppError {
    AppError::new(ErrorCode::AiInvalidInput)
}

/// 真正的整数（不是布尔、不是小数），在范围内。
fn int(value: Option<&Value>, low: i64, high: i64) -> AppResult<i64> {
    value
        .filter(|v| v.is_i64() || v.is_u64())
        .and_then(Value::as_i64)
        .filter(|n| (low..=high).contains(n))
        .ok_or_else(invalid)
}

fn text(value: Option<&Value>, limit: usize) -> String {
    let s = match value {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    s.chars().take(limit).collect()
}

/// 页面交来的表格分析，校验并裁剪。
pub fn check_tables(tables: &Value) -> AppResult<Vec<Value>> {
    let list = tables.as_array().filter(|l| !l.is_empty() && l.len() <= TABLES).ok_or_else(invalid)?;
    let mut out = Vec::new();
    for t in list {
        let rows = int(t.get("rows"), 1, ROWS)?;
        let cols = int(t.get("cols"), 1, COLS)?;
        let sigs = t
            .get("signatures")
            .and_then(Value::as_array)
            .filter(|s| s.len() as i64 == rows && s.iter().all(|x| x.as_str().is_some_and(|x| x.chars().count() <= 80)))
            .ok_or_else(invalid)?;
        let columns = t
            .get("columns")
            .and_then(Value::as_array)
            .filter(|c| c.len() as i64 == cols && c.iter().all(Value::is_object))
            .ok_or_else(invalid)?;
        let sample = t
            .get("sample")
            .and_then(Value::as_array)
            .filter(|s| s.len() <= SAMPLE && s.iter().all(|r| r.get("cells").is_some_and(Value::is_array)))
            .ok_or_else(invalid)?;
        let columns: Vec<Value> = columns
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let conf = c.get("conf").filter(|v| v.is_number()).and_then(Value::as_f64).map(|f| (f * 100.0).round() / 100.0).filter(|f| f.is_finite());
                json!({"i": n, "type": text(c.get("type"), 12), "conf": conf.map_or(json!(0), |f| json!(f)), "head": text(c.get("head"), CELL)})
            })
            .collect();
        let limit = rows.max(cols);
        let mut rows_out = Vec::new();
        for r in sample {
            let mut cells = Vec::new();
            for c in r
                .get("cells")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .take(COLS as usize)
            {
                let Some(c) = c.as_object() else { continue };
                let mut cell = Map::new();
                for (k, v) in c {
                    match k.as_str() {
                        "t" => {
                            cell.insert(k.clone(), json!(text(Some(v), CELL)));
                        }
                        "c" | "cs" | "rs" => {
                            cell.insert(k.clone(), json!(int(Some(v), 0, limit)?));
                        }
                        _ => {}
                    }
                }
                cells.push(Value::Object(cell));
            }
            rows_out.push(json!({"i": int(r.get("i"), 0, rows - 1)?, "role": text(r.get("role"), 10), "cells": cells}));
        }
        out.push(json!({"rows": rows, "cols": cols, "signatures": sigs, "columns": columns, "sample": rows_out}));
    }
    Ok(out)
}

/// 角色和签名相同的连续行合成「起-止:角色:签名」：长表几行就说完。
fn runs(signatures: &[Value]) -> Vec<String> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    for line in signatures.iter().filter_map(Value::as_str) {
        let (n, rest) = line.split_once(':').unwrap_or((line, ""));
        match out.last_mut() {
            Some(prev) if prev.1 == rest => prev.2 = n.to_owned(),
            _ => out.push((n.to_owned(), rest.to_owned(), n.to_owned())),
        }
    }
    out.into_iter().map(|(a, rest, b)| if a == b { format!("{a}:{rest}") } else { format!("{a}-{b}:{rest}") }).collect()
}

pub fn table_material(tables: &[Value]) -> String {
    let mut items: Vec<Value> = tables
        .iter()
        .map(|t| {
            let mut sigs = runs(t["signatures"].as_array().map(Vec::as_slice).unwrap_or_default());
            if sigs.len() > 400 {
                // 还是太长：开头、结尾和所有不是数据的行，中间用一个省略号。
                let n = sigs.len();
                let keep = |i: usize, s: &str| i < 150 || i >= n - 100 || !s.contains(":data:");
                let mut short: Vec<String> = Vec::new();
                for (i, s) in sigs.iter().enumerate() {
                    if keep(i, s) {
                        short.push(s.clone());
                    } else if short.last().is_none_or(|l| l != "…") {
                        short.push("…".into());
                    }
                }
                sigs = short;
            }
            json!({"rows": t["rows"], "cols": t["cols"], "signatures": sigs, "columns": t["columns"], "sample": t["sample"]})
        })
        .collect();
    let dump = |items: &[Value]| json!({"tables": items}).to_string();
    let mut text = dump(&items);
    while text.chars().count() > MATERIAL && items.iter().any(|i| i["sample"].as_array().is_some_and(|s| s.len() > 6)) {
        for i in &mut items {
            if let Some(s) = i["sample"].as_array().filter(|s| s.len() > 6) {
                let halved: Vec<Value> = s.iter().step_by(2).cloned().collect();
                i["sample"] = Value::Array(halved);
            }
        }
        text = dump(&items);
    }
    text
}

pub fn table_messages(tables: &[Value]) -> Vec<Value> {
    let marks = Marks::new();
    let material = marks.clean(&table_material(tables));
    vec![
        json!({"role": "system", "content": PROMPT.replace("{open}", &marks.open).replace("{close}", &marks.close)}),
        json!({"role": "user", "content": format!("{}\n{material}\n{}", marks.open, marks.close)}),
    ]
}

/// 缓存键：分析内容 + 模型 + 版本。与原系统的键不同（迁移后每张表多问一次，不影响结果）。
pub fn cache_key(table: &Value, model: &str) -> String {
    let blob = hy_core::stored::python_json(&json!({"t": table, "m": model, "v": VERSION}), true);
    Sha256::digest(blob.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn conf(value: Option<&Value>) -> f64 {
    value.filter(|v| v.is_number()).and_then(Value::as_f64).map_or(0.7, |f| f.clamp(0.0, 1.0))
}

fn index(value: Option<&Value>, below: i64) -> Option<i64> {
    value.filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64).filter(|i| (0..below).contains(i))
}

/// 对照发出去的表核对模型的回答：不认识的行、列、角色、类型都去掉。
pub fn parse_plans(content: &str, tables: &[Value]) -> AppResult<Vec<Value>> {
    let value = object(content)?;
    let items = value
        .get("tables")
        .and_then(Value::as_array)
        .filter(|i| i.len() == tables.len())
        .ok_or(ErrorCode::AiBadResponse)?;
    let empty = Map::new();
    let mut plans = Vec::new();
    for (item, t) in items.iter().zip(tables) {
        let item = item.as_object().unwrap_or(&empty);
        let (rows, cols) = (t["rows"].as_i64().unwrap_or(0), t["cols"].as_i64().unwrap_or(0));
        let list = |k: &str| item.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let row_plans: Vec<Value> = list("rows")
            .iter()
            .take(300)
            .filter_map(|r| {
                let i = index(r.get("i"), rows)?;
                let role = r.get("role").and_then(Value::as_str).filter(|x| ROLES.contains(x))?;
                Some(json!({"i": i, "role": role, "conf": conf(r.get("conf"))}))
            })
            .collect();
        let col_plans: Vec<Value> = list("cols")
            .iter()
            .take(COLS as usize)
            .filter_map(|c| {
                let i = index(c.get("i"), cols)?;
                let kind = c.get("type").and_then(Value::as_str).filter(|x| TYPES.contains(x))?;
                Some(json!({"i": i, "type": kind, "conf": conf(c.get("conf"))}))
            })
            .collect();
        let emphasis: Vec<i64> = list("emphasis").iter().filter_map(|e| index(Some(e), cols)).take(1).collect();
        let purpose = item.get("purpose").and_then(Value::as_str).and_then(|p| PURPOSES.iter().find(|(k, ..)| *k == p));
        let (purpose, label, label_en) = purpose.copied().unwrap_or(("other", "", ""));
        let label = hy_core::i18n::pick(label, label_en);
        let theme = item.get("theme").and_then(Value::as_str).filter(|x| THEMES.contains(x)).unwrap_or_default();
        plans.push(json!({"purpose": purpose, "purposeLabel": label, "theme": theme, "rows": row_plans, "cols": col_plans, "emphasis": emphasis}));
    }
    Ok(plans)
}
