//! hy-vault：与原系统数据文件的兼容性、密钥规则、记录绑定、DPAPI 文件。

use hy_vault::{Dpapi, Durability, Protector, Sealer, Store, VaultError, VaultResult, read_protected, write_protected};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// 测试用：不加密的“保护”。原系统夹具也用它生成，`.key` 里就是原始密钥。
struct Identity;

impl Protector for Identity {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(plain.to_vec())
    }
    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}

/// 仓库内的临时目录（本机不允许写用户目录），结束时删除。
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        Self(dir)
    }
    fn copy_fixture(&self, name: &str) -> PathBuf {
        let target = self.0.join(name);
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name), &target)
            .unwrap_or_else(|e| panic!("{e}"));
        target
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const CACHE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS bodies(mid TEXT PRIMARY KEY, size INTEGER, at REAL, blob BLOB);";

#[test]
fn opens_stores_written_by_the_original_python_classes() {
    let dir = Scratch::new("legacy");
    let cache = dir.copy_fixture("legacy-cache.db");
    dir.copy_fixture("legacy-cache.key");
    let store = Store::open(&cache, &Identity, Durability::Normal, CACHE_SCHEMA).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(store.kv_get::<Value>("prefs"), Ok(Some(json!({"theme": "深色", "n": 3}))));
    assert_eq!(store.kv_get::<Value>("recipient_groups"), Ok(Some(json!([["项目组", ["a@x.com"]]]))));
    assert_eq!(store.kv_get::<Value>("missing"), Ok(None));
    let blob: Vec<u8> = store
        .db()
        .query_row("SELECT blob FROM bodies WHERE mid='m1'", [], |r| r.get(0))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(store.sealer().open("body:m1", &blob).ok().as_deref(), Some(&b"raw mime bytes"[..]));
    // 新写的记录原系统也能读：格式相同，这里用同一把钥读回。
    store.kv_set("prefs", &json!({"theme": "浅色"})).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(store.kv_get::<Value>("prefs"), Ok(Some(json!({"theme": "浅色"}))));
    assert_eq!(store.kv_keys("re").unwrap_or_default(), ["recipient_groups"]);

    let tasks = dir.copy_fixture("legacy-tasks.db");
    dir.copy_fixture("legacy-tasks.key");
    let store = Store::open(&tasks, &Identity, Durability::Full, "").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(store.kv_get::<Value>("settings"), Ok(Some(json!({"export": true}))));
}

#[test]
fn missing_key_with_data_is_locked_never_replaced() {
    let dir = Scratch::new("nokey");
    let cache = dir.copy_fixture("legacy-cache.db");
    let before = std::fs::read(&cache).unwrap_or_default();
    assert_eq!(Store::open(&cache, &Identity, Durability::Normal, "").err(), Some(VaultError::Locked));
    assert!(!cache.with_extension("key").exists(), "no new key written");
    assert_eq!(std::fs::read(&cache).unwrap_or_default(), before, "data untouched");
}

#[test]
fn wrong_key_cannot_read_records() {
    let dir = Scratch::new("wrongkey");
    let cache = dir.copy_fixture("legacy-cache.db");
    std::fs::write(cache.with_extension("key"), [7u8; 32]).unwrap_or_else(|e| panic!("{e}"));
    let store = Store::open(&cache, &Identity, Durability::Normal, "").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(store.kv_get::<Value>("prefs"), Err(VaultError::Locked));
}

#[test]
fn new_store_creates_its_key_and_records_are_bound_to_their_names() {
    let dir = Scratch::new("new");
    let path = dir.0.join("acct.memory.db");
    let store = Store::open(&path, &Identity, Durability::Normal, "").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(std::fs::read(dir.0.join("acct.memory.key")).map(|k| k.len()).ok(), Some(32));
    let s = store.sealer();
    let blob = s.seal_json("card:m1", &json!({"a": 1})).unwrap_or_default();
    assert_eq!(s.open_json::<Value>("card:m1", &blob), Ok(json!({"a": 1})));
    assert_eq!(s.open_json::<Value>("card:m2", &blob), Err(VaultError::Locked), "moved record");
    assert_eq!(s.open("x", &blob[..10]), Err(VaultError::Locked));
    drop(store);
    let again = Store::open(&path, &Identity, Durability::Normal, "").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(again.sealer().open_json::<Value>("card:m1", &blob), Ok(json!({"a": 1})), "same key on reopen");
    assert!(Sealer::new(&[0u8; 31]).is_err());
}

#[test]
fn protected_files_round_trip_atomically() {
    let dir = Scratch::new("file");
    let path = dir.0.join("sub").join("ai.bin");
    assert_eq!(read_protected::<Value>(&Identity, &path), Ok(None));
    write_protected(&Identity, &path, &json!({"provider": "x"})).unwrap_or_else(|e| panic!("{e:?}"));
    write_protected(&Identity, &path, &json!({"provider": "y"})).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(read_protected::<Value>(&Identity, &path), Ok(Some(json!({"provider": "y"}))));
    let leftovers = std::fs::read_dir(path.parent().unwrap_or(&dir.0)).map(|d| d.count()).unwrap_or(0);
    assert_eq!(leftovers, 1, "no temporary files left");
    std::fs::write(&path, b"not json").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(read_protected::<Value>(&Identity, &path), Err(VaultError::Invalid));
}

#[cfg(windows)]
#[test]
fn real_dpapi_round_trip() {
    let sealed = Dpapi.protect(b"secret").unwrap_or_else(|e| panic!("{e:?}"));
    assert_ne!(sealed, b"secret");
    assert_eq!(Dpapi.unprotect(&sealed).ok().as_deref(), Some(&b"secret"[..]));
    assert_eq!(Dpapi.unprotect(b"garbage"), Err(VaultError::Locked));
}

#[test]
fn wal_only_data_also_counts_as_data() {
    let dir = Scratch::new("walonly");
    let path = dir.0.join("t.db");
    std::fs::write(&path, b"").unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.0.join("t.db-wal"), b"pending").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(Store::open(&path, &Identity, Durability::Full, "").err(), Some(VaultError::Locked));
}

#[test]
fn concurrent_first_open_agrees_on_one_key() {
    let dir = Scratch::new("race");
    let path = dir.0.join("r.db");
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let p = path.clone();
            std::thread::spawn(move || {
                Store::open(&p, &Identity, Durability::Normal, "").map(|s| *s.sealer().key_bytes())
            })
        })
        .collect();
    let keys: Vec<[u8; 32]> = handles.into_iter().filter_map(|h| h.join().ok()?.ok()).collect();
    assert!(!keys.is_empty() && keys.iter().all(|k| *k == keys[0]), "all openers use the same key");
    assert_eq!(std::fs::read(path.with_extension("key")).ok().as_deref(), Some(&keys[0][..]));
}
