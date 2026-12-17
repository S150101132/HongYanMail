//! 任务中心（照搬原系统 tests/test_tasks.py 的 CenterTests；工作簿是原系统造的同一套）。

use chrono::{DateTime, TimeZone, Utc};
use hy_core::ErrorCode;
use hy_tasks::center::{Ctx, TaskCenter};
use hy_tasks::transfer::{self, Books, DONE_FILE, JSON_FILE, OPEN_FILE};
use hy_vault::{Protector, VaultResult};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Identity;

impl Protector for Identity {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(plain.to_vec())
    }
    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}

struct Setup {
    root: PathBuf,
    folder: PathBuf,
    center: TaskCenter,
    now: Arc<Mutex<DateTime<Utc>>>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn ok<T>(r: hy_core::AppResult<T>) -> T {
    r.unwrap_or_else(|e| panic!("{e}"))
}

fn setup(name: &str) -> Setup {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("center-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("任务");
    std::fs::create_dir_all(&folder).unwrap_or_else(|e| panic!("{e}"));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/books/default");
    for f in [OPEN_FILE, DONE_FILE] {
        std::fs::copy(fixture.join(f), folder.join(f)).unwrap_or_else(|e| panic!("{e}"));
    }
    let now = Arc::new(Mutex::new(Utc.with_ymd_and_hms(2026, 10, 20, 8, 0, 0).single().unwrap_or_default()));
    let clock = now.clone();
    let center = ok(TaskCenter::open(
        &root.join("tasks"),
        &Identity,
        Some(Box::new(move || *clock.lock().unwrap_or_else(|e| e.into_inner()))),
    ));
    ok(center.set_folder(&folder.to_string_lossy()));
    Setup { root, folder, center, now }
}

fn books(folder: &Path) -> Books {
    [OPEN_FILE, DONE_FILE]
        .iter()
        .map(|f| ((*f).to_owned(), std::fs::read(folder.join(f)).unwrap_or_default()))
        .collect()
}

fn fields(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

impl Setup {
    fn live(&self) -> Value {
        let result = ok(self.center.import_books("live"));
        assert_eq!(result["export"]["state"], "ok", "{result}");
        result
    }

    fn rev(&self, id: i64) -> Option<i64> {
        self.center.store.rev(id)
    }

    fn task(&self, id: i64) -> hy_tasks::rules::Task {
        ok(self.center.task(id))
    }
}

#[test]
fn a_trial_import_never_writes_the_task_folder() {
    let s = setup("trial");
    let before = books(&s.folder);
    let result = ok(s.center.import_books("trial"));
    assert_eq!(result["verify"]["counts"], json!({"open": 3, "done": 2, "canceled": 1, "total": 6}));
    assert_eq!(books(&s.folder), before);
    assert!(!s.folder.join(JSON_FILE).exists());
    assert!(s.center.dir.join("export-trial").join(OPEN_FILE).exists());
}

#[test]
fn a_live_import_exports_equivalent_workbooks_and_json() {
    let s = setup("live");
    s.live();
    let back = ok(transfer::parse_books(&books(&s.folder))).tasks;
    let mine: Vec<_> = s.center.store.tasks().into_values().collect();
    assert_eq!(transfer::diff_tasks(&back, &mine), vec![]);
    let body: Value =
        serde_json::from_slice(&std::fs::read(s.folder.join(JSON_FILE)).unwrap_or_default()).unwrap_or_default();
    assert_eq!(body["counts"], json!({"未完成": 3, "已完成": 2, "已取消": 1, "合计": 6}));
}

#[test]
fn a_new_task_gets_the_next_number_and_only_allowed_defaults() {
    let s = setup("create");
    s.live();
    let result = ok(s.center.create(&Ctx::default(), &fields(json!({"content": "新任务", "system": "BI"})), ""));
    let t = s.task(334); // 比最大编号（333）大一。
    assert_eq!((t.status.as_str(), t.owner.as_str(), t.updated.shown()), ("未开始", "用户本人", "2026-10-20"));
    assert_eq!((t.priority.as_str(), t.start.shown(), t.due.shown(), t.acceptance.as_str()), ("", "", "", ""));
    assert!(result["verify"]["open"].as_array().is_some_and(|o| o.iter().any(|t| t["id"] == 334)));
    assert_eq!(result["verify"]["counts"]["open"], 4);
    assert!(result["export"]["message"].as_str().is_some_and(|m| m.contains("新增334任务")), "{result}");
}

#[test]
fn complete_defaults_to_today_and_moves_the_task_in_the_folder() {
    let s = setup("complete");
    s.live();
    ok(s.center.complete(&Ctx::default(), 333, s.rev(333), "", ""));
    let t = s.task(333);
    assert_eq!((t.status.as_str(), t.end.shown(), t.updated.shown()), ("已完成", "2026-10-20", "2026-10-20"));
    ok(s.center.complete(&Ctx::default(), 330, s.rev(330), "2026-10-18", ""));
    assert_eq!(s.task(330).end.shown(), "2026-10-18");
    let back = ok(transfer::parse_books(&books(&s.folder))).tasks;
    assert_eq!(back.iter().find(|t| t.id == 333).map(|t| t.status.as_str()), Some("已完成"));
    *s.now.lock().unwrap_or_else(|e| e.into_inner()) =
        Utc.with_ymd_and_hms(2026, 10, 21, 8, 0, 0).single().unwrap_or_default();
    assert_eq!(s.center.today(), "2026-10-21");
}

#[test]
fn cancel_needs_a_reason_and_sets_no_date_unless_given() {
    let s = setup("cancel");
    s.live();
    let code = s.center.cancel(&Ctx::default(), 333, s.rev(333), "", "").err().map(|e| e.code);
    assert_eq!(code, Some(ErrorCode::TaskReasonRequired));
    ok(s.center.cancel(&Ctx::default(), 333, s.rev(333), "客户不再需要", ""));
    let t = s.task(333);
    assert_eq!((t.status.as_str(), t.end.shown()), ("已取消", ""));
    assert!(t.history.ends_with("2026-10-20：已取消：客户不再需要"));
}

#[test]
fn blocked_needs_its_blocker_and_a_final_status_needs_its_action() {
    let s = setup("rules");
    s.live();
    let code = |v: Value| s.center.update(&Ctx::default(), 333, s.rev(333), &fields(v), "", "").err().map(|e| e.code);
    assert_eq!(code(json!({"status": "受阻"})), Some(ErrorCode::TaskBlockerRequired));
    assert_eq!(code(json!({"status": "已完成"})), Some(ErrorCode::TaskStatusInvalid));
    assert!(code(json!({"due": "下周"})).is_some());
}

#[test]
fn progress_appends_and_keeps_the_old_history() {
    let s = setup("progress");
    s.live();
    let old = s.task(302).history;
    ok(s.center.progress(&Ctx::default(), 302, s.rev(302), "客户回复已排期", "2026-10-19", true, &Map::new()));
    let t = s.task(302);
    assert!(t.history.starts_with(&old) && t.history.ends_with("\n2026-10-19：客户回复已排期"));
    assert_eq!((t.latest.as_str(), t.updated.shown()), ("2026-10-19：客户回复已排期", "2026-10-19"));
    let events = ok(s.center.store.events(Some(302), None));
    let last = events.last().map(|e| e.2.clone()).unwrap_or_default();
    assert_eq!((last["kind"].as_str(), last["changes"]["history"][0].as_str()), (Some("progress"), Some(old.as_str())));
    let code = s
        .center
        .update(&Ctx::default(), 302, s.rev(302), &fields(json!({"history": "改写"})), "", "")
        .err()
        .map(|e| e.code);
    assert_eq!(code, Some(ErrorCode::TaskReasonRequired));
}

#[test]
fn a_stale_revision_is_refused_and_reopen_keeps_the_number() {
    let s = setup("conflict");
    s.live();
    let rev = s.rev(333);
    ok(s.center.update(&Ctx::default(), 333, rev, &fields(json!({"next": "联系客户"})), "", ""));
    let code =
        s.center.update(&Ctx::default(), 333, rev, &fields(json!({"next": "另一个"})), "", "").err().map(|e| e.code);
    assert_eq!(code, Some(ErrorCode::TaskConflict));
    ok(s.center.reopen(&Ctx::default(), 331, s.rev(331), "进行中", "客户又提出问题"));
    assert_eq!((s.task(331).status.as_str(), s.task(331).end.shown()), ("进行中", ""));
    let back = ok(transfer::parse_books(&books(&s.folder))).tasks;
    assert!(back.iter().any(|t| t.id == 331 && t.status == "进行中"));
}

#[test]
fn an_open_excel_file_holds_the_export_but_the_change_is_saved() {
    let s = setup("locked");
    s.live();
    std::fs::write(s.folder.join(format!("~${OPEN_FILE}")), b"lock").unwrap_or_else(|e| panic!("{e}"));
    let result = ok(s.center.update(&Ctx::default(), 333, s.rev(333), &fields(json!({"next": "联系客户"})), "", ""));
    assert_eq!(result["export"]["state"], "locked");
    assert_eq!(s.task(333).next, "联系客户");
    std::fs::remove_file(s.folder.join(format!("~${OPEN_FILE}"))).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.center.export("")["state"], "ok");
}
