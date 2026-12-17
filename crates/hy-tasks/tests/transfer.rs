//! 任务文件夹往返：工作簿和 `任务数据.json` 都用原系统（tests/test_tasks.py 的造表函数）生成，
//! 原系统读出的结果（parsed.json）作对照。

use hy_core::ErrorCode;
use hy_tasks::rules::{Task, When};
use hy_tasks::transfer::{self, Books, DONE_FILE, OPEN_FILE, Report, Template};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/books").join(name)
}

fn books(name: &str) -> Books {
    [OPEN_FILE, DONE_FILE]
        .iter()
        .map(|f| ((*f).to_owned(), std::fs::read(fixture(name).join(f)).unwrap_or_else(|e| panic!("{e}"))))
        .collect()
}

fn python(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(fixture(name).join("parsed.json")).unwrap_or_else(|e| panic!("{e}")))
        .unwrap_or_else(|e| panic!("{e}"))
}

fn parsed(name: &str) -> transfer::Parsed {
    transfer::parse_books(&books(name)).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn reads_the_task_workbooks_exactly_as_the_original_system_did() {
    for name in ["default", "textdate", "empty", "duplicate"] {
        let (got, want) = (parsed(name), python(name));
        let tasks: Vec<Task> = serde_json::from_value(want["tasks"].clone()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.tasks, tasks, "{name}: tasks, their order and kept cell types");
        let report: Report = serde_json::from_value(want["report"].clone()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.report, report, "{name}: report");
        let template: Template = serde_json::from_value(want["template"].clone()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.template, template, "{name}: template");
        assert_eq!(
            serde_json::to_value(&got.template).unwrap_or_else(|e| panic!("{e}")),
            want["template"],
            "{name}: template stored in the same shape"
        );
    }
    let tasks = parsed("default").tasks;
    let t = |id: i64| tasks.iter().find(|t| t.id == id).cloned().unwrap_or_default();
    assert_eq!((t(302).updated.as_day(), t(1).history.as_str()), (Some("2026-10-06"), "12"));
    assert_eq!(parsed("textdate").tasks[0].due, When::text("2026-10-01至10-03"));
    assert_eq!(parsed("duplicate").report.blocking, vec!["duplicates"]);
}

#[test]
fn the_round_trip_is_lossless_and_gives_the_same_bytes_every_time() {
    for name in ["default", "textdate", "empty"] {
        let p = parsed(name);
        let (books, diffs) =
            transfer::roundtrip(&p.tasks, &p.template, Some(transfer::NOTE)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(diffs, vec![], "{name}");
        let (again, _) =
            transfer::roundtrip(&p.tasks, &p.template, Some(transfer::NOTE)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(books, again, "{name}: deterministic");
        let back = transfer::parse_books(&books).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back.tasks, p.tasks, "{name}");
    }
}

#[test]
fn an_edited_value_that_no_longer_fits_its_kept_cell_type_is_written_as_text() {
    let mut p = parsed("default");
    let one = p.tasks.iter_mut().find(|t| t.id == 1).unwrap_or_else(|| panic!("task 1"));
    one.history = "十二".into(); // 导入时是数字格。
    let (books, diffs) = transfer::roundtrip(&p.tasks, &p.template, None).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        diffs.iter().map(|d| d.field.as_str()).collect::<Vec<_>>(),
        vec!["cells"],
        "the value survives; only the kept type changes"
    );
    let back = transfer::parse_books(&books).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(back.tasks.iter().find(|t| t.id == 1).map(|t| t.history.as_str()), Some("十二"));
}

#[test]
fn moving_a_task_or_changing_the_layout_is_reported() {
    let p = parsed("default");
    let mut moved = p.tasks.clone();
    moved.swap(0, 1);
    for (i, t) in moved.iter_mut().enumerate() {
        t.extra.insert("order".into(), json!(i));
    }
    assert_eq!(
        transfer::diff_tasks(&p.tasks, &moved).iter().map(|d| d.field.clone()).collect::<Vec<_>>(),
        vec!["order:未完成任务"]
    );
    let mut other = p.template.clone();
    if let Some(s) = other.sheets.get_mut("已完成任务") {
        s.layout.pane = None;
    }
    assert_eq!(
        transfer::diff_layout(&p.template, &other).iter().map(|d| d.field.clone()).collect::<Vec<_>>(),
        vec!["layout:已完成任务:pane"]
    );
}

#[test]
fn bad_folders_give_fixed_codes() {
    let mut only_one = books("default");
    only_one.remove(DONE_FILE);
    assert_eq!(transfer::parse_books(&only_one).err().map(|e| e.code), Some(ErrorCode::TaskFolderInvalid));
    let mut swapped = books("default");
    let open = swapped.get(OPEN_FILE).cloned().unwrap_or_default();
    swapped.insert(DONE_FILE.into(), open);
    assert_eq!(transfer::parse_books(&swapped).err().map(|e| e.code), Some(ErrorCode::TaskImportLayout));
}

fn events() -> Vec<(i64, String, Value)> {
    vec![
        (
            1,
            "confirmed".into(),
            json!({"task": 302, "at": "2026-10-01T08:00:00+00:00", "kind": "progress", "changes": {"latest": ["", "新进展"], "odd": 1}}),
        ),
        (2, "pending".into(), json!({"task": 1, "kind": "edited", "changes": {}})),
    ]
}

#[test]
fn the_json_file_is_byte_for_byte_what_the_original_system_wrote_and_restores() {
    let p = parsed("default");
    let links = vec![json!({"task": 302, "mid": "m1", "subject": null, "at": 1.5})];
    let made = transfer::build_json(&p.tasks, &events(), &links).unwrap_or_else(|e| panic!("{e}"));
    let want = std::fs::read(fixture("default").join("任务数据.json")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(String::from_utf8_lossy(&made), String::from_utf8_lossy(&want));
    let (tasks, restored, linked) = transfer::parse_json(&made).unwrap_or_else(|e| panic!("{e}"));
    let mut by_id = p.tasks.clone();
    by_id.sort_by_key(|t| t.id);
    assert_eq!(tasks, by_id, "the file lists tasks by number; the kept order restores the sheets");
    let expect: Vec<(i64, String, Value)> = events()
        .into_iter()
        .map(|(_, review, mut e)| {
            let task = e["task"].as_i64().unwrap_or(0);
            e.as_object_mut().map(|m| m.remove("task"));
            (task, review, e)
        })
        .collect();
    let mut restored_sorted = restored.clone();
    restored_sorted.sort_by_key(|(t, _, _)| *t);
    let mut expect_sorted = expect;
    expect_sorted.sort_by_key(|(t, _, _)| *t);
    assert_eq!(restored_sorted, expect_sorted);
    assert_eq!(linked, links);
    assert_eq!(
        transfer::parse_json(b"{\"format\": \"other\"}").err().map(|e| e.code),
        Some(ErrorCode::TaskImportInvalid)
    );
}

#[test]
fn files_are_replaced_together_and_put_back_when_one_fails() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("transfer-files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("a.txt"), b"old a").unwrap_or_else(|e| panic!("{e}"));
    let files =
        [("a.txt".to_owned(), b"new a".to_vec()), ("b.txt".to_owned(), b"new b".to_vec())].into_iter().collect();
    transfer::write_files(&dir, &files).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(std::fs::read(dir.join("b.txt")).unwrap_or_default(), b"new b");
    // c 的目标是个文件夹：替换失败，a 放回原样，没有新文件留下。
    std::fs::create_dir_all(dir.join("c.txt")).unwrap_or_else(|e| panic!("{e}"));
    let files = [("a.txt".to_owned(), b"newer a".to_vec()), ("c.txt".to_owned(), b"c".to_vec())].into_iter().collect();
    let err = transfer::write_files(&dir, &files).err().map(|e| e.code);
    assert!(
        matches!(err, Some(ErrorCode::TaskExportFailed | ErrorCode::TaskExportInUse | ErrorCode::TaskExportDenied)),
        "{err:?}"
    );
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap_or_default(), b"new a");
    let left: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".hongyan-tmp"))
        .collect();
    assert!(left.is_empty());
    assert!(transfer::locked(&dir, &["x.xlsx"]) == dir.join("~$x.xlsx").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
