//! 加密 SQLite 库：打开/建密钥、WAL、事务，以及所有库共有的 `kv` 表。

use crate::{Protector, Sealer, VaultError, VaultResult};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// 写入落盘强度。正式记录（任务）用 `Full`，可重建的数据用 `Normal`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Durability {
    Normal,
    Full,
}

/// 一个加密库。表结构由使用方建（`execute_batch`），记录的封装和 kv 表由这里提供。
pub struct Store {
    path: PathBuf,
    sealer: Sealer,
    db: Mutex<Connection>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("path", &self.path).finish_non_exhaustive()
    }
}

/// `acct.db` → `acct.key`（与 Python `Path.with_suffix('.key')` 相同）。
pub fn key_path(path: &Path) -> PathBuf {
    path.with_extension("key")
}

/// 库文件或它的 WAL 里是否已有数据。读不出文件信息（权限、被占用）时按“有数据”处理：宁可锁定，也不新建密钥。
fn has_data(path: &Path) -> VaultResult<bool> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    for p in [path.to_owned(), PathBuf::from(wal)] {
        match std::fs::metadata(&p) {
            Ok(m) if m.len() > 0 => return Ok(true),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(VaultError::Locked),
        }
    }
    Ok(false)
}

impl Store {
    /// 打开（或首次创建）`path` 处的库。
    ///
    /// 统一的密钥规则（原系统四处不一致，存档库丢钥时会静默新建）：
    /// 有 `.key` 就解开它；没有 `.key` 但库里已有数据 → `Locked`，绝不新建空库覆盖；
    /// 两者都没有才生成新密钥。
    pub fn open(path: &Path, protector: &dyn Protector, durability: Durability, schema: &str) -> VaultResult<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|_| VaultError::Io)?;
        }
        let key_file = key_path(path);
        let key = match std::fs::read(&key_file) {
            Ok(sealed) => protector.unprotect(&sealed)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if has_data(path)? {
                    return Err(VaultError::Locked);
                }
                let key = Sealer::generate_key()?;
                // 只创建、不替换：两个同时首次打开的人里，后到的用先到的那把钥。
                if crate::file::create_exclusive(&key_file, &protector.protect(&key)?)? {
                    key.to_vec()
                } else {
                    protector.unprotect(&std::fs::read(&key_file).map_err(|_| VaultError::Io)?)?
                }
            }
            Err(_) => return Err(VaultError::Io),
        };
        let sealer = Sealer::new(&key)?;
        let db = Connection::open(path).map_err(|_| VaultError::Io)?;
        let sync = match durability {
            Durability::Normal => "NORMAL",
            Durability::Full => "FULL",
        };
        db.execute_batch(&format!(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous={sync}; PRAGMA temp_store=MEMORY;
             CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, blob BLOB); {schema}"
        ))
        .map_err(|_| VaultError::Io)?;
        Ok(Self { path: path.to_owned(), sealer, db: Mutex::new(db) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sealer(&self) -> &Sealer {
        &self.sealer
    }

    /// 独占使用连接（同一时刻只有一个写者；事务用 `Connection::transaction`）。
    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// kv 表：AAD 为 `kv:<键>`。没有这个键时 `Ok(None)`；解不开时 `Locked`。
    pub fn kv_get<T: DeserializeOwned>(&self, key: &str) -> VaultResult<Option<T>> {
        let blob: Option<Vec<u8>> = self
            .db()
            .query_row("SELECT blob FROM kv WHERE k=?1", params![key], |r| r.get(0))
            .optional()
            .map_err(|_| VaultError::Io)?;
        blob.map(|b| self.sealer.open_json(&format!("kv:{key}"), &b)).transpose()
    }

    pub fn kv_set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> VaultResult<()> {
        let blob = self.sealer.seal_json(&format!("kv:{key}"), value)?;
        self.db()
            .execute("INSERT OR REPLACE INTO kv VALUES (?1, ?2)", params![key, blob])
            .map(drop)
            .map_err(|_| VaultError::Io)
    }

    pub fn kv_remove(&self, key: &str) -> VaultResult<()> {
        self.db().execute("DELETE FROM kv WHERE k=?1", params![key]).map(drop).map_err(|_| VaultError::Io)
    }

    /// 键名以 `prefix` 开头的所有 kv 键。
    pub fn kv_keys(&self, prefix: &str) -> VaultResult<Vec<String>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT k FROM kv WHERE substr(k, 1, ?2) = ?1").map_err(|_| VaultError::Io)?;
        let rows = stmt
            .query_map(params![prefix, prefix.chars().count() as i64], |r| r.get::<_, String>(0))
            .map_err(|_| VaultError::Io)?;
        rows.collect::<Result<_, _>>().map_err(|_| VaultError::Io)
    }
}
