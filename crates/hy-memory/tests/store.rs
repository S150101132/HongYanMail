//! 工作记忆库：读原系统写的库（兼容）、写入后重开、丢钥不新建、清除。

use hy_core::ErrorCode;
use hy_memory::facts::Fact;
use hy_memory::store::MemoryStore;
use hy_vault::{Protector, VaultResult};
use serde_json::{Value, json};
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
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("memory-{name}-{}", std::process::id()));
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

fn open(path: &Path) -> MemoryStore {
    MemoryStore::open(path, &Identity).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn reads_a_store_written_by_the_original_system() {
    let scratch = Scratch::new("python");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for f in ["python.db", "python.key"] {
        std::fs::copy(fixtures.join(f), scratch.0.join(f)).unwrap_or_else(|e| panic!("{e}"));
    }
    let store = open(&scratch.0.join("python.db"));
    assert_eq!(store.card("m1").map(|c| c["oneLine"].clone()), Some(json!("合成卡片")));
    assert_eq!(store.rules()[0]["sender"], "a@b.c");
    let facts = store.facts();
    assert_eq!((facts["f-1"].text.as_str(), facts["f-1"].sources[0].internal), ("合成事实", true));
    let profile: Option<Value> = store.get("profile");
    assert_eq!(profile.map(|p| p[0]["text"].clone()), Some(json!("合成条目")));
    assert_eq!(store.project_key("NG BI"), "9d147fd4d145c55a9d5387a766651d02", "same plain key column as the original");
}

#[test]
fn writes_reopen_and_clear() {
    let scratch = Scratch::new("rw");
    let path = scratch.0.join("acct.memory.db");
    {
        let store = open(&path);
        store.put_card("m9", &json!({"kind": "do"})).unwrap_or_else(|e| panic!("{e}"));
        store.put_rule(&json!({"id": "r9"})).unwrap_or_else(|e| panic!("{e}"));
        let fact = Fact {
            id: "f-9".into(),
            project: "SAP".into(),
            kind: "date".into(),
            text: "t".into(),
            state: "current".into(),
            ..Fact::default()
        };
        store.put_fact(&fact).unwrap_or_else(|e| panic!("{e}"));
        store.set("notes", &json!([])).unwrap_or_else(|e| panic!("{e}"));
        assert!(store.put_rule(&json!({"no": "id"})).is_err());
        assert_eq!(store.drop_cards(&|_| false).unwrap_or_else(|e| panic!("{e}")), 0, "new cards stay");
    }
    let store = open(&path);
    assert!(store.has_card("m9") && store.facts().contains_key("f-9") && store.rules().len() == 1);
    assert_eq!(store.get::<Value>("notes"), Some(json!([])));
    store.delete_rule("r9").unwrap_or_else(|e| panic!("{e}"));
    store.clear().unwrap_or_else(|e| panic!("{e}"));
    assert!(store.card("m9").is_none() && store.facts().is_empty() && store.get::<Value>("notes").is_none());
}

#[test]
fn a_store_without_its_key_is_never_started_over() {
    let scratch = Scratch::new("nokey");
    let path = scratch.0.join("acct.memory.db");
    open(&path).put_card("m1", &json!({})).unwrap_or_else(|e| panic!("{e}"));
    std::fs::remove_file(scratch.0.join("acct.memory.key")).unwrap_or_else(|e| panic!("{e}"));
    let err = MemoryStore::open(&path, &Identity).err().map(|e| e.code);
    assert_eq!(err, Some(ErrorCode::MemoryKeyMissing));
    std::fs::write(scratch.0.join("acct.memory.key"), [7u8; 32]).unwrap_or_else(|e| panic!("{e}"));
    let err = MemoryStore::open(&path, &Identity).err().map(|e| e.code);
    assert_eq!(err, Some(ErrorCode::MemoryKeyMissing), "a wrong key opens nothing: an error, not an empty memory");
}

#[test]
fn a_store_holding_only_settings_still_detects_a_wrong_key() {
    let scratch = Scratch::new("kvonly");
    let path = scratch.0.join("acct.memory.db");
    open(&path).set("profile", &json!([{"id": "p", "group": "ways", "text": "t"}])).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(scratch.0.join("acct.memory.key"), [7u8; 32]).unwrap_or_else(|e| panic!("{e}"));
    let err = MemoryStore::open(&path, &Identity).err().map(|e| e.code);
    assert_eq!(err, Some(ErrorCode::MemoryKeyMissing), "never opened as empty, so the next write cannot destroy it");
}

#[test]
fn nulls_in_stored_records_never_drop_the_record() {
    use hy_memory::{notes, profile};
    let fact: Result<Fact, _> = serde_json::from_value(
        json!({"id": "f", "project": "P", "type": null, "text": "t", "date": null,
        "sources": [{"mid": "m", "messageId": null, "internal": null}], "state": "current", "replaces": null, "actor": null, "seq": null}),
    );
    assert!(fact.is_ok(), "{fact:?}");
    let kept =
        notes::notes(&json!([{"id": "n", "title": "T", "lines": [{"text": "a", "by": null, "mid": null, "at": null}],
        "match": null, "log": null, "stale": null, "folder": null, "state": null, "used": null, "locked": null}]));
    assert_eq!((kept.len(), kept.first().map(|n| n.is_current())), (1, Some(true)));
    let entries = profile::entries(
        &json!([{"id": "p", "group": "ways", "text": "t", "email": null, "state": null, "at": null, "by": null}]),
    );
    assert_eq!(entries.len(), 1);
    let projects: Result<Vec<hy_core::project::Project>, _> =
        serde_json::from_value(json!([{"name": "NG", "parent": null, "aliases": null, "role": null}]));
    assert!(projects.is_ok());
}
