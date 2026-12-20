//! 周报的任务部分：与原系统 report.py 对同样输入的结果相同（fixtures/report.json 由原系统生成）。

use hy_core::ErrorCode;
use hy_tasks::report;
use hy_tasks::rules::Task;
use hy_tasks::story::Event;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/report.json")).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_week_material_matches_the_original() {
    let f = fixture();
    let tasks: Vec<Task> = serde_json::from_value(f["tasks"].clone()).unwrap_or_else(|e| panic!("{e}"));
    let events: Vec<Event> = serde_json::from_value(f["events"].clone()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(report::gather(&tasks, &events, "2026-03-02", "2026-03-08"), f["gather"]);
    let plan = f["plan"].as_array().cloned().unwrap_or_default();
    assert_eq!(json!(report::expand_plan(&plan)), f["expand"]);
    assert_eq!(report::expand_plan(&vec![report::empty()["plan"][0].clone(); 7]), None);
    assert_eq!(report::empty(), f["empty"]);
    for (day, want) in
        ["2026-03-04", "2027-01-01", "2026-12-28"].iter().zip(f["weeks"].as_array().into_iter().flatten())
    {
        let (mon, sun, year, week) = report::week_of(day).unwrap_or_else(|| panic!("{day}"));
        assert_eq!(json!([mon, sun, year, week, report::week_key(year, week)]), *want);
    }
}

#[test]
fn edits_keep_the_text_and_refuse_bad_shapes() {
    let mut record = report::empty();
    record["days"][0] = json!("  原样保留  ");
    record["plan"][1]["morning"] = json!(["a", "b", "c"]);
    record["plan"][1]["extra"] = json!(1);
    let kept = report::edits(&record).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((kept["days"][0].as_str(), kept["plan"][1].get("extra")), (Some("  原样保留  "), None));
    record["plan"][1]["morning"] = json!(["a", "b", "c", "d"]);
    assert_eq!(report::edits(&record).err().map(|e| e.code), Some(ErrorCode::WeeklyInvalid));
}
