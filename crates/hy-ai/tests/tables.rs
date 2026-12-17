//! 照搬原系统 tests/test_ai_tables.py。

use hy_ai::tables::{cache_key, check_tables, parse_plans, table_material, table_messages};
use serde_json::{Value, json};

fn summary(rows: usize, cols: usize) -> Value {
    let sigs: Vec<String> =
        (0..rows).map(|r| format!("{r}:{}:s{}", if r == 0 { "head" } else { "data" }, "n".repeat(cols - 1))).collect();
    let columns: Vec<Value> = (0..cols)
        .map(|c| json!({"i": c, "type": if c == 0 { "text" } else { "number" }, "conf": 0.9, "head": if c > 0 { "费用" } else { "项目" }}))
        .collect();
    json!({"rows": rows, "cols": cols, "signatures": sigs, "columns": columns, "sample": [
        {"i": 0, "role": "head", "cells": [{"c": 0, "t": "项目"}, {"c": 1, "t": "费用"}]},
        {"i": rows - 1, "role": "data", "cells": [{"c": 0, "t": "合计"}, {"c": 1, "t": "110.33"}]}
    ]})
}

fn checked(v: Value) -> Vec<Value> {
    check_tables(&v).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn runs_of_rows_collapse() {
    let t = checked(json!([summary(500, 3)]));
    let material: Value = serde_json::from_str(&table_material(&t)).unwrap_or_default();
    assert_eq!(material["tables"][0]["signatures"], json!(["0:head:snn", "1-499:data:snn"]));
}

#[test]
fn marks_wrap_the_material_and_cells_are_data() {
    let m = table_messages(&checked(json!([summary(4, 3)])));
    let (system, user) = (m[0]["content"].as_str().unwrap_or_default(), m[1]["content"].as_str().unwrap_or_default());
    let open = user.lines().next().unwrap_or_default();
    assert!(open.starts_with("<<<MAIL-"));
    assert!(system.contains(open));
    assert!(system.contains("你不改任何内容"));
    assert!(user.contains("110.33"));
}

#[test]
fn bad_input() {
    let good = summary(4, 3);
    let with = |k: &str, v: Value| {
        let mut g = good.clone();
        g[k] = v;
        json!([g])
    };
    for bad in [
        json!([]),
        json!("x"),
        json!([good.clone(), good.clone(), good.clone(), good.clone(), good.clone(), good.clone()]),
        with("rows", json!(0)),
        with("signatures", json!(["0:x", "0:x", "0:x"])),
        with("columns", json!([])),
        with("rows", json!(2001)),
        with("sample", json!("x")),
        with("rows", json!(true)),
    ] {
        assert!(check_tables(&bad).is_err(), "{bad}");
    }
}

#[test]
fn plan_is_checked() {
    let t = checked(json!([summary(4, 3)]));
    let content = json!({"tables": [{"purpose": "expense", "theme": "report", "emphasis": [1, 2, 9],
        "rows": [{"i": 3, "role": "total", "conf": 0.95}, {"i": 9, "role": "total"}, {"i": 1, "role": "boss"}],
        "cols": [{"i": 1, "type": "money", "conf": 2}, {"i": 7, "type": "money"}, {"i": 2, "type": "cash"}]}]});
    let plan = &parse_plans(&content.to_string(), &t).unwrap_or_else(|e| panic!("{e}"))[0];
    assert_eq!(plan["rows"], json!([{"i": 3, "role": "total", "conf": 0.95}]));
    assert_eq!(plan["cols"], json!([{"i": 1, "type": "money", "conf": 1.0}]));
    assert_eq!(
        (&plan["purpose"], &plan["purposeLabel"], &plan["theme"], &plan["emphasis"]),
        (&json!("expense"), &json!("费用表"), &json!("report"), &json!([1]))
    );
    let odd =
        &parse_plans(r#"{"tables": [{"purpose": "x", "theme": "neon"}]}"#, &t).unwrap_or_else(|e| panic!("{e}"))[0];
    assert_eq!((&odd["purpose"], &odd["theme"], &odd["rows"]), (&json!("other"), &json!(""), &json!([])));
    for content in [r#"{"tables": []}"#, "no json", r#"{"tables": "x"}"#] {
        assert!(parse_plans(content, &t).is_err(), "{content}");
    }
}

#[test]
fn cache_keys_match_the_original_system_so_its_cached_tables_are_reused() {
    // Python: cache_key({'headers': ['项目', 'Owner'], 'rows': [['NG', 'Ali']], 'n': 2}, 'gemini')
    let table = json!({"headers": ["项目", "Owner"], "rows": [["NG", "Ali"]], "n": 2});
    assert_eq!(cache_key(&table, "gemini"), "68ffd51e8290dde0bd33c7fa8502f172");
}
