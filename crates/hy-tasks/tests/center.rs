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
    ok(s.center.reopen(&Ctx::default(), 331, s.rev(331), "进行中", "客户又提出问题", Some("等客户确认")));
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

#[test]
fn undo_takes_back_a_mistaken_update_from_mail_and_unlinks_the_mail() {
    let s = setup("undo");
    s.live();
    let mail = fields(json!({"mid": "m9", "subject": "别的项目", "date": "2026-10-19 09:00"}));
    let ctx = Ctx { actor: "ai".into(), mails: vec![mail], ..Ctx::default() };
    ok(s.center.progress(&ctx, 330, s.rev(330), "其实属于别的任务", "", true, &fields(json!({"next": "错的下一步"}))));
    assert_eq!(ok(s.center.store.links(Some(330))).len(), 1);
    let seq = ok(s.center.undoable(330)).last().copied().unwrap_or_else(|| panic!("nothing to undo"));
    ok(s.center.undo(seq));
    let t = s.task(330);
    assert_eq!((t.next.as_str(), t.latest.as_str()), ("", " 前后有空格 "));
    assert!(
        t.history.contains("其实属于别的任务")
            && t.history.ends_with("撤销记录进展：其实属于别的任务（邮件：别的项目，10-19）"),
        "{}",
        t.history
    );
    assert!(ok(s.center.store.links(Some(330))).is_empty());
    assert!(!ok(s.center.undoable(330)).contains(&seq), "an undone change cannot be undone twice");
    assert_eq!(s.center.undo(seq).err().map(|e| e.code), Some(ErrorCode::TaskUndoUnavailable));
}

#[test]
fn a_plan_previews_without_writing_then_runs_new_tasks_first() {
    let s = setup("plan");
    s.live();
    let plan = ok(hy_tasks::actions::check_actions(&json!([
        {"op": "progress", "id": 333, "text": "拆出 #N1 跟进", "fields": {"blockers": "依赖 #N1"}},
        {"op": "create", "ref": "N1", "fields": {"content": "子任务", "system": "CRM"}},
        {"op": "complete", "id": 999}
    ])));
    let before = s.center.store.tasks();
    let preview = ok(s.center.preview(&plan));
    assert_eq!(s.center.store.tasks(), before, "a preview writes nothing");
    assert_eq!((preview[1]["id"].as_i64(), preview[2]["error"].as_str()), (Some(334), Some("TASK_NOT_FOUND")));
    assert!(preview[0]["changes"]["blockers"][1].as_str().is_some_and(|b| b == "依赖 #334"), "{}", preview[0]);
    let result = ok(s.center.run_plan(&plan, "把 333 拆一个子任务"));
    assert_eq!(
        (result["done"].as_array().map(Vec::len), result["failed"][0]["code"].as_str()),
        (Some(2), Some("TASK_NOT_FOUND"))
    );
    let t = s.task(333);
    assert!(t.history.ends_with("拆出 #334 跟进") && t.blockers == "依赖 #334");
    let events = ok(s.center.store.events(Some(333), None));
    assert_eq!(
        events.last().map(|e| (e.2["actor"].clone(), e.2["basis"].clone())),
        Some((json!("ai"), json!("把 333 拆一个子任务")))
    );
}

#[test]
fn an_ai_suggestion_waits_for_review_and_runs_when_accepted() {
    let s = setup("suggest");
    s.live();
    let action =
        ok(hy_tasks::actions::check_actions(&json!([{"op": "update", "id": 333, "fields": {"next": "约会议"}}])))
            .remove(0);
    let preview = ok(s.center.preview(std::slice::from_ref(&action))).remove(0);
    ok(s.center.suggest(&action, &preview, "邮件里说要开会", ""));
    assert_eq!(s.task(333).next, "", "nothing changes before it is accepted");
    let seq = ok(s.center.store.events(Some(333), Some("pending"))).last().map(|e| e.0).unwrap_or_default();
    ok(s.center.review(seq, true));
    assert_eq!(s.task(333).next, "约会议");
    assert_eq!(ok(s.center.store.pending_count()), 0);
}

#[test]
fn views_list_search_and_detail() {
    let s = setup("views");
    s.live();
    let open = ok(s.center.overview("open", ""));
    assert_eq!(open["rows"].as_array().map(Vec::len), Some(3));
    assert!(
        !ok(s.center.overview("all", ""))
            .get("rows")
            .and_then(Value::as_array)
            .is_some_and(|r| r.iter().any(|r| r["overdue"] == true))
    );
    assert!(s.center.overview("bogus", "").is_err());
    let detail = ok(s.center.get(302));
    assert_eq!(
        (detail["task"]["updated"].as_str(), detail["sheet"].as_str()),
        (Some("2026-10-06"), Some("未完成任务"))
    );
    ok(s.center.update(&Ctx::default(), 333, s.rev(333), &fields(json!({"due": "2026-10-01"})), "", ""));
    assert_eq!(ok(s.center.get(333))["overdue"], true);
    let story = ok(s.center.story(333, 2));
    assert!(
        story["steps"].as_array().is_some_and(|st| !st.is_empty())
            && story["missing"].as_array().is_some_and(|m| !m.is_empty())
    );
}

#[test]
fn an_outside_edit_holds_the_export_until_read_in_for_review() {
    let s = setup("external");
    s.live();
    // 在鸿雁外改工作簿：把 333 的下一步改掉（用库里的任务生成一份改过的工作簿）。
    let mut tasks: Vec<_> = s.center.store.tasks().into_values().collect();
    if let Some(t) = tasks.iter_mut().find(|t| t.id == 333) {
        t.next = "外面改的".into();
    }
    let template: transfer::Template = serde_json::from_value(ok(s.center.store.get("template")).unwrap_or_default())
        .unwrap_or_else(|e| panic!("{e}"));
    let (outside, _) = ok(transfer::roundtrip(&tasks, &template, Some(transfer::NOTE)));
    std::fs::write(s.folder.join(OPEN_FILE), &outside[OPEN_FILE]).unwrap_or_else(|e| panic!("{e}"));
    let result = ok(s.center.update(&Ctx::default(), 302, s.rev(302), &fields(json!({"next": "我改的"})), "", ""));
    assert_eq!(result["export"]["state"], "external");
    assert_eq!(
        std::fs::read(s.folder.join(OPEN_FILE)).unwrap_or_default(),
        outside[OPEN_FILE],
        "an outside edit is never overwritten"
    );
    let resolved = ok(s.center.resolve_external("import"));
    assert_eq!((resolved["pending"].as_i64(), resolved["export"]["state"].as_str()), (Some(1), Some("ok")));
    let seq = ok(s.center.pending())[0]["seq"].as_i64().unwrap_or_default();
    ok(s.center.review(seq, true));
    assert_eq!((s.task(333).next.as_str(), s.task(302).next.as_str()), ("外面改的", "我改的"));
}

#[test]
fn restore_from_the_json_brings_back_tasks_and_history() {
    let s = setup("restore");
    s.live();
    ok(s.center.progress(&Ctx::default(), 333, s.rev(333), "恢复前的进展", "", true, &Map::new()));
    let before = s.center.store.tasks();
    let events = ok(s.center.store.events(None, None)).len();
    let other = setup("restore-to");
    for f in [OPEN_FILE, DONE_FILE, JSON_FILE] {
        std::fs::copy(s.folder.join(f), other.folder.join(f)).unwrap_or_else(|e| panic!("{e}"));
    }
    ok(other.center.restore("trial"));
    assert_eq!(other.center.store.tasks(), before);
    assert_eq!(ok(other.center.store.events(None, None)).len(), events);
    let compared = ok(other.center.compare());
    assert_eq!(compared["count"], 0, "{compared}");
}
