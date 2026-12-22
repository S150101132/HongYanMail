//! 从原来的 Python 版复制资料：用原系统生成的夹具。原来的文件不变；待发的信不带过来；任务不写共用的文件夹。

#[path = "../../hy-mail/tests/common/mod.rs"]
mod common;

use common::{Identity, Scratch};
use hy_app::import;
use hy_mail::cache::MailCache;
use hy_tasks::center::TaskCenter;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

/// 相对路径 → 内容。
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for entry in ok(std::fs::read_dir(dir)).flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() {
            out.extend(files(&entry.path()).into_iter().map(|(k, v)| (format!("{name}/{k}"), v)));
        } else {
            out.insert(name, ok(std::fs::read(entry.path())));
        }
    }
    out
}

#[test]
fn old_data_is_copied_once_without_waiting_mail_or_live_tasks() {
    let scratch = Scratch::new("import");
    let (old, new) = (scratch.0.join("old"), scratch.0.join("new"));
    for dir in ["cache", "tasks", "drafts", "outbox"] {
        ok(std::fs::create_dir_all(old.join(dir)));
    }
    ok(std::fs::create_dir_all(&new));
    ok(std::fs::write(old.join("outbox/sent.bin"), "x"));
    ok(std::fs::write(old.join("drafts/d.bin"), "x"));
    ok(std::fs::write(old.join("mcp.key"), "x"));
    ok(std::fs::write(old.join("account.bin"), "login"));
    let book = scratch.0.join("excel");
    ok(std::fs::create_dir_all(&book));
    {
        let cache = ok(MailCache::open(&old.join("cache/abc.db"), &Identity));
        ok(cache.set("outbox", &json!([{"local_id": "d"}])));
        ok(cache.set("unsentHeld", &json!([{"local_id": "e"}])));
        ok(cache.set("prefs", &json!({"signature": "王"})));
        let store = ok(hy_tasks::store::TaskStore::open(&old.join("tasks/tasks.db"), &Identity));
        let kv = [("settings".to_owned(), json!({"folder": book.to_string_lossy(), "mode": "live"}))];
        ok(store.commit(hy_tasks::store::Commit { kv: kv.into_iter().collect(), ..Default::default() }));
    }
    let before = files(&old);
    assert!(import::is_fresh(&new));
    ok(import::import(&old, &new, &Identity));
    assert_eq!(files(&old), before, "原来的资料不能变");
    assert!(!import::is_fresh(&new));
    assert!(!new.join("mcp.key").exists() && !new.join("importing").exists());
    assert!(new.join("drafts/d.bin").exists() && new.join("account.bin").exists());
    assert!(new.join("outbox/sent.bin").exists(), "“可能已经发出”的提醒要在");
    let cache = ok(MailCache::open(&new.join("cache/abc.db"), &Identity));
    assert_eq!(cache.get::<Value>("outbox"), Some(json!([])), "两版不能各发一次");
    assert_eq!(cache.get::<Value>("unsentHeld"), Some(json!([])));
    assert_eq!(cache.get::<Value>("prefs"), Some(json!({"signature": "王"})));
    assert_eq!(ok(TaskCenter::open(&new.join("tasks"), &Identity, None)).mode(), "trial");
    assert_eq!(ok(TaskCenter::open(&old.join("tasks"), &Identity, None)).mode(), "live");
    assert!(files(&book).is_empty(), "共用的任务文件夹没有被写");
}
