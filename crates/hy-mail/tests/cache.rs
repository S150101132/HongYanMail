//! 本机缓存：读原系统写的库，以及缓存规则。

use hy_core::model::MessageSummary;
use hy_mail::{MailCache, Row};
use hy_vault::{Protector, VaultResult};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug)]
struct Identity;

impl Protector for Identity {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(plain.to_vec())
    }
    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}

/// 仓库内的临时目录，结束时删除。
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mail-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        Self(dir)
    }
    fn fixture_cache(&self) -> PathBuf {
        for name in ["cache.db", "cache.key"] {
            std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name), self.0.join(name))
                .unwrap_or_else(|e| panic!("{e}"));
        }
        self.0.join("cache.db")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> MailCache {
    MailCache::open(path, &Identity).unwrap_or_else(|e| panic!("{e:?}"))
}

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

#[test]
fn reads_the_original_cache_unchanged() {
    let scratch = Scratch::new("legacy");
    let cache = open(&scratch.fixture_cache());
    let expected: Value = ok(serde_json::from_str(include_str!("fixtures/expected.json")));
    for (id, row) in expected["rows"].as_object().into_iter().flatten() {
        let got = cache.summary(id).unwrap_or_else(|| panic!("row {id}"));
        assert_eq!(ok(serde_json::to_value(&got)), *row, "row {id} round-trips to the same JSON");
    }
    let (inbox, total) = cache.summaries("1", 0, 10, false);
    assert_eq!((inbox.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), total), (vec!["102", "101"], 2));
    assert_eq!(cache.summaries("1", 0, 10, true).0.len(), 1, "unread only");
    assert_eq!(
        ok(cache.get_body("101")).as_deref(),
        Some(&b"From: wang@example.invalid\r\nSubject: x\r\n\r\nbody"[..])
    );
    assert_eq!(cache.get::<Value>("folders"), Some(json!([{"id": "1", "name": "收件箱", "role": "inbox"}])));
    assert_eq!(cache.search("budget", 10, None).len(), 1);
    assert!(cache.search("shared", 10, None).is_empty(), "shared mailboxes stay out of own search");
}

#[test]
fn rows_built_here_match_the_original_shape() {
    let expected: Value = ok(serde_json::from_str(include_str!("fixtures/expected.json")));
    let item = MessageSummary {
        remote_id: "102".into(),
        folder_id: "1".into(),
        subject: "Budget review".into(),
        sender: "li@example.invalid".into(),
        date_text: "2026-12-02 10:00:00".into(),
        flags: ok(serde_json::from_value(json!({"read": false}))),
        preview: "numbers inside".into(),
        recipients: "me@example.invalid, boss@example.invalid".into(),
        size: Some(4096),
        schedule_at: Some("2026-12-20T08:00:00Z".into()),
        tags: vec!["t1".into()],
    };
    assert_eq!(ok(serde_json::to_value(Row::from_summary(&item))), expected["rows"]["102"]);
}

fn row(id: &str, fid: &str, ts: f64) -> Row {
    Row { id: id.into(), fid: fid.into(), subject: format!("s{id}"), ts, ..Row::default() }
}

#[test]
fn complete_first_page_drops_vanished_rows_only_in_its_window() {
    let scratch = Scratch::new("window");
    let cache = open(&scratch.0.join("c.db"));
    ok(cache.put_summaries("1", &[row("a", "1", 30.0), row("b", "1", 20.0), row("c", "1", 10.0)], true));
    // 新的第一页是 x、a、c：b 在这一页的时间范围内却不见了 → 删。
    ok(cache.put_summaries("1", &[row("x", "1", 40.0), row("a", "1", 30.0), row("c", "1", 10.0)], true));
    assert_eq!(cache.known_ids("1"), ["x", "a", "c"]);
    // 比这一页最老的还老的行不受影响。
    ok(cache.put_summaries("1", &[row("x", "1", 40.0)], true));
    assert_eq!(cache.known_ids("1"), ["x", "a", "c"]);
    // 第二页不删任何东西。
    ok(cache.put_summaries("1", &[row("d", "1", 5.0)], false));
    assert_eq!(cache.known_ids("1"), ["x", "a", "c", "d"]);
    drop(cache);
    assert_eq!(open(&scratch.0.join("c.db")).known_ids("1"), ["x", "a", "c", "d"], "persisted");
}

#[test]
fn modify_moves_and_merges_flags() {
    let scratch = Scratch::new("modify");
    let cache = open(&scratch.0.join("c.db"));
    ok(cache.put_summaries("1", &[row("a", "1", 1.0)], false));
    ok(cache.modify("a", |r| {
        r.fid = "5".into();
        r.flags.insert("read".into(), true);
    }));
    ok(cache.modify("missing", |r| r.fid = "9".into()));
    assert!(cache.known_ids("1").is_empty());
    assert_eq!(cache.known_ids("5"), ["a"]);
    drop(cache);
    let again = open(&scratch.0.join("c.db"));
    assert!(again.summary("a").is_some_and(|r| r.flag("read") && r.fid == "5"));
    assert!(again.summary("missing").is_none());
}

#[test]
fn shared_mailbox_rows_leave_with_the_share() {
    let scratch = Scratch::new("shared");
    let cache = open(&scratch.0.join("c.db"));
    let mut shared = row("9@ops", "1@ops", 1.0);
    shared.mailbox = Some("ops".into());
    ok(cache.put_summaries("1@ops", &[shared], false));
    ok(cache.put_body("9@ops", b"raw"));
    ok(cache.put_body("8@ops", b"body whose row is gone"));
    ok(cache.drop_mailboxes(&HashSet::from(["ops".to_owned()]), &[]));
    assert!(cache.has_body("9@ops"));
    ok(cache.drop_mailboxes(&HashSet::new(), &["ops".to_owned()]));
    assert!(cache.summary("9@ops").is_none() && !cache.has_body("9@ops"));
    assert!(!cache.has_body("8@ops"), "orphan bodies of a revoked mailbox go too");
}

#[test]
fn corrupt_body_is_forgotten() {
    let scratch = Scratch::new("corrupt");
    let path = scratch.0.join("c.db");
    let cache = open(&path);
    ok(cache.put_body("m", b"raw"));
    drop(cache);
    let conn = ok(rusqlite::Connection::open(&path));
    ok(conn.execute("UPDATE bodies SET blob = x'00112233445566778899aabbccddeeff00'", []));
    drop(conn);
    let cache = open(&path);
    assert!(cache.has_body("m"));
    assert_eq!(ok(cache.get_body("m")), None);
    assert!(!cache.has_body("m"));
}
