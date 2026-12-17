//! 任务库：读原系统写的库（兼容）、事务、版本冲突、整体替换、备份、丢钥不新建。

use hy_core::ErrorCode;
use hy_tasks::rules::Task;
use hy_tasks::store::{Commit, TaskStore};
use hy_vault::{Protector, VaultResult};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Identity;

impl Protector for Identity {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(plain.to_vec())
    }
    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tasks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> TaskStore {
    TaskStore::open(path, &Identity).unwrap_or_else(|e| panic!("{e}"))
}

fn task(id: i64, content: &str) -> Task {
    Task { content: content.into(), status: "进行中".into(), ..Task::blank(id) }
}

#[test]
fn reads_a_store_written_by_the_original_system() {
    let scratch = Scratch::new("python");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for f in ["python.db", "python.key"] {
        std::fs::copy(fixtures.join(f), scratch.0.join(f)).unwrap_or_else(|e| panic!("{e}"));
    }
    let store = open(&scratch.0.join("python.db"));
    let t = store.task(1).unwrap_or_default();
    assert_eq!(
        (t.content.as_str(), t.latest.as_str(), t.due.as_str(), store.rev(1)),
        ("合成任务", "第二版", "2026-10-20", Some(2))
    );
    let events = store.events(Some(1), None).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        (events[0].1.as_str(), events[0].2["kind"].clone(), events[0].2["task"].clone()),
        ("confirmed", json!("create"), json!(1))
    );
    let links = store.links(Some(1)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((links[0]["subject"].clone(), links[0]["review"].clone()), (json!("合成邮件"), json!("confirmed")));
    assert_eq!(store.get("imported").unwrap_or_else(|e| panic!("{e}")), Some(json!(true)));
    // 在原系统的库上继续写：版本接着涨。
    store
        .commit(Commit {
            tasks: vec![Task { latest: "第三版".into(), ..t }],
            expect: BTreeMap::from([(1, 2)]),
            ..Commit::default()
        })
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(open(&scratch.0.join("python.db")).rev(1), Some(3));
}

#[test]
fn commits_check_versions_and_survive_reopening() {
    let scratch = Scratch::new("rw");
    let path = scratch.0.join("tasks.db");
    let store = open(&path);
    let first = Commit {
        tasks: vec![task(1, "一"), task(2, "二")],
        events: vec![(1, "pending".into(), json!({"kind": "ai", "task": 99}))],
        links: vec![json!({"task": 2, "mid": "m"})],
        kv: vec![("k".into(), json!({"a": 1}))],
        ..Commit::default()
    };
    store.commit(first).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(store.pending_count().unwrap_or_default(), 1);
    let (seq, _, event) = store.events(None, Some("pending")).unwrap_or_default().remove(0);
    assert_eq!(event["task"], json!(1), "the row's task wins over one written in the event");
    let stale = Commit { tasks: vec![task(1, "改")], expect: BTreeMap::from([(1, 7)]), ..Commit::default() };
    assert_eq!(store.commit(stale).err().map(|e| e.code), Some(ErrorCode::TaskConflict));
    assert_eq!(
        store.commit(Commit { reviews: vec![(seq, "maybe".into())], ..Commit::default() }).err().map(|e| e.code),
        Some(ErrorCode::TaskInvalid)
    );
    store
        .commit(Commit {
            reviews: vec![(seq, "accepted".into())],
            tasks: vec![task(1, "改")],
            expect: BTreeMap::from([(1, 1)]),
            ..Commit::default()
        })
        .unwrap_or_else(|e| panic!("{e}"));
    let lid = store.links(Some(2)).unwrap_or_default()[0]["id"].as_str().unwrap_or_default().to_owned();
    store.commit(Commit { unlink: vec![lid], ..Commit::default() }).unwrap_or_else(|e| panic!("{e}"));
    drop(store);
    let store = open(&path);
    assert_eq!(
        (store.task(1).map(|t| t.content), store.rev(1), store.pending_count().unwrap_or(9)),
        (Some("改".into()), Some(2), 0)
    );
    assert!(store.links(None).unwrap_or_default().is_empty());
    assert_eq!(store.on_disk().unwrap_or_default().len(), 2);
    store
        .commit(Commit { tasks: vec![task(5, "导入")], replace: true, ..Commit::default() })
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(store.tasks().keys().copied().collect::<Vec<_>>(), [5]);
    assert!(
        store.events(None, None).unwrap_or_default().is_empty() && store.get("k").unwrap_or_default().is_some(),
        "replace keeps settings"
    );
    let backup = scratch.0.join("backup").join("tasks.db");
    store.backup(&backup).unwrap_or_else(|e| panic!("{e}"));
    store.backup(&backup).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(open(&backup).task(5).map(|t| t.content), Some("导入".into()));
}

#[test]
fn a_store_without_its_key_is_never_started_over() {
    let scratch = Scratch::new("nokey");
    let path = scratch.0.join("tasks.db");
    open(&path).commit(Commit { tasks: vec![task(1, "一")], ..Commit::default() }).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(scratch.0.join("tasks.key"), [7u8; 32]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(TaskStore::open(&path, &Identity).err().map(|e| e.code), Some(ErrorCode::TaskStoreLocked));
    std::fs::remove_file(scratch.0.join("tasks.key")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(TaskStore::open(&path, &Identity).err().map(|e| e.code), Some(ErrorCode::TaskStoreLocked));
}
