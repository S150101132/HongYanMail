//! 任务表规则。

use hy_core::ErrorCode;
use hy_tasks::rules::{self, Task, When};
use serde_json::{Map, Value, json};

fn fields(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[test]
fn dates_texts_and_fields_are_checked() {
    assert!(
        rules::is_day("2026-02-28")
            && !rules::is_day("2026-02-30")
            && !rules::is_day("2026-2-28")
            && !rules::is_day("２026-02-28")
    );
    assert_eq!(rules::day(" ", false).unwrap_or_else(|e| panic!("{e}")), "");
    assert!(rules::day("", true).is_err());
    assert!(rules::text("a\u{1}b", false).is_err() && rules::text(" ", true).is_err());
    assert_eq!(rules::text("a\r\nb\tc", false).unwrap_or_else(|e| panic!("{e}")), "a\nb\tc");
    let allowed = ["content", "due", "priority", "status"];
    let ok = rules::check_fields(
        &fields(json!({"content": "写周报", "due": "2026-10-20", "priority": "高", "status": "受阻"})),
        &allowed,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ok.len(), 4);
    for (bad, code) in [
        (json!({"owner": "x"}), ErrorCode::TaskInvalid),
        (json!({"due": "2026-13-01"}), ErrorCode::TaskInvalid),
        (json!({"priority": "急"}), ErrorCode::TaskInvalid),
        (json!({"priority": null}), ErrorCode::TaskInvalid),
        (json!({"status": "已完成"}), ErrorCode::TaskStatusInvalid),
        (json!({"status": null}), ErrorCode::TaskStatusInvalid),
        (json!({"content": ""}), ErrorCode::TaskInvalid),
        (json!({"content": 3}), ErrorCode::TaskInvalid),
    ] {
        assert_eq!(rules::check_fields(&fields(bad.clone()), &allowed).err().map(|e| e.code), Some(code), "{bad}");
    }
}

#[test]
fn status_history_and_what_is_left_to_confirm() {
    let mut t = Task { status: "受阻".into(), due: "2026-10-01".into(), ..Task::blank(7) };
    assert_eq!(rules::check_blocked(&t).err().map(|e| e.code), Some(ErrorCode::TaskBlockerRequired));
    t.blockers = "等客户".into();
    assert!(rules::check_blocked(&t).is_ok());
    assert!(rules::overdue(&t, "2026-10-02") && !rules::overdue(&t, "2026-10-01"));
    assert_eq!(rules::missing(&t), ["owner", "acceptance"]);
    assert_eq!(rules::append_history("", "2026-10-01", " 开始 "), "2026-10-01：开始");
    assert_eq!(rules::append_history("a", "2026-10-02", "b"), "a\n2026-10-02：b");
    assert_eq!(
        (rules::sheet_of("已完成"), rules::sheet_of("已取消"), rules::sheet_of("进行中")),
        ("已完成任务", "已取消任务", "未完成任务")
    );
    let stored: Task = serde_json::from_value(json!({"id": 3, "content": "c", "custom": 1})).unwrap_or_default();
    assert_eq!(
        (stored.id, stored.status.as_str(), serde_json::to_value(&stored).unwrap_or_default()["custom"].clone()),
        (3, "", json!(1))
    );
}

#[test]
fn nulls_in_a_stored_task_read_as_empty() {
    let t: Result<Task, _> = serde_json::from_value(json!({"id": 1, "content": "c", "due": null, "owner": null}));
    assert_eq!(t.map(|t| (t.due, t.owner)).ok(), Some((When::default(), String::new())));
}

#[test]
fn a_date_kept_as_excel_text_survives_and_is_never_a_day() {
    let raw = json!({"id": 2, "status": "进行中", "due": {"text": "下周"}, "start": "2026-01-05"});
    let t: Task = serde_json::from_value(raw.clone()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((t.due.shown(), t.due.as_day(), t.start.as_day()), ("下周", None, Some("2026-01-05")));
    assert_eq!(serde_json::to_value(&t).unwrap_or_else(|e| panic!("{e}"))["due"], raw["due"]);
    let looks_like_a_day: Task =
        serde_json::from_value(json!({"id": 3, "status": "进行中", "due": {"text": "2020-01-01"}}))
            .unwrap_or_else(|e| panic!("{e}"));
    assert!(!rules::overdue(&looks_like_a_day, "2026-01-01"), "the original system never treats kept text as a date");
}
