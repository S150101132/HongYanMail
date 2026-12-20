//! 工作记忆的加密库（原系统 `memory/store.py`）：理解卡片、纠正规则、工作事实和小设置，每个账号一个，
//! 放在邮件缓存旁边。
//!
//! 与邮件缓存同一方案（hy-vault）：SQLite 只存 AES-GCM 密文（记录身份作 AAD），密钥由 DPAPI 保护。
//! 卡片、规则、事实解密后留在内存（最多几千条）。与邮件缓存不同，它不能从服务器重建（每张卡片花过一次 AI），
//! 所以有数据却解不开时报 `MEMORY_KEY_MISSING`，绝不新建空库。事实另有两列明文：项目名的 HMAC 和状态。

use crate::facts::Fact;
use hy_core::{AppError, AppResult, ErrorCode};
use hy_vault::{Durability, Protector, Store, VaultError};
use rusqlite::params;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS cards(mid TEXT PRIMARY KEY, at REAL NOT NULL, blob BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS rules(id TEXT PRIMARY KEY, blob BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS facts(id TEXT PRIMARY KEY, pkey TEXT NOT NULL, state TEXT NOT NULL, at REAL NOT NULL, blob BLOB NOT NULL);";
/// 邮件已不在缓存里的卡片，过这么久后删掉。
const CARD_DAYS: f64 = 30.0;

#[derive(Default)]
struct State {
    cards: BTreeMap<String, Value>,
    rules: BTreeMap<String, Value>,
    facts: BTreeMap<String, Fact>,
}

/// 一个账号的工作记忆库。
pub struct MemoryStore {
    store: Store,
    /// 项目键：`sha256(b"hongyan-memory-project" + key)`，与原系统相同。
    pkey: [u8; 32],
    state: Mutex<State>,
}

impl std::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStore").field("path", &self.store.path()).finish_non_exhaustive()
    }
}

fn unavailable(_: impl Sized) -> AppError {
    AppError::new(ErrorCode::MemoryUnavailable)
}

fn vault(e: VaultError) -> AppError {
    match e {
        VaultError::Locked => AppError::new(ErrorCode::MemoryKeyMissing),
        _ => AppError::new(ErrorCode::MemoryUnavailable),
    }
}

/// HMAC-SHA256（RFC 2104），只用于项目键。
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().into()
}

impl MemoryStore {
    pub fn open(path: &Path, protector: &dyn Protector) -> AppResult<Self> {
        let store = Store::open(path, protector, Durability::Normal, SCHEMA).map_err(vault)?;
        let pkey: [u8; 32] = Sha256::new()
            .chain_update(b"hongyan-memory-project")
            .chain_update(store.sealer().key_bytes())
            .finalize()
            .into();
        let mut state = State::default();
        let mut stored = 0usize;
        {
            let db = store.db();
            let rows = |sql: &str| -> AppResult<Vec<(String, Vec<u8>)>> {
                let mut stmt = db.prepare(sql).map_err(unavailable)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))
                    .map_err(unavailable)?;
                Ok(rows.flatten().collect())
            };
            for (id, blob) in rows("SELECT id, blob FROM facts ORDER BY at")? {
                stored += 1;
                if let Ok(f) = store.sealer().open_json::<Fact>(&format!("fact:{id}"), &blob) {
                    state.facts.insert(id, f);
                }
            }
            for (mid, blob) in rows("SELECT mid, blob FROM cards")? {
                stored += 1;
                if let Ok(c) = store.sealer().open_json::<Value>(&format!("card:{mid}"), &blob) {
                    state.cards.insert(mid, c); // 坏的卡片下次重新生成。
                }
            }
            for (id, blob) in rows("SELECT id, blob FROM rules")? {
                stored += 1;
                if let Ok(r) = store.sealer().open_json::<Value>(&format!("rule:{id}"), &blob) {
                    state.rules.insert(id, r);
                }
            }
        }
        // 只有设置（关于我、资料、项目）时也要能发现钥匙不对：至少有一条设置解得开。
        let kv_rows: Vec<(String, Vec<u8>)> = {
            let db = store.db();
            let mut stmt = db.prepare("SELECT k, blob FROM kv WHERE blob IS NOT NULL").map_err(unavailable)?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).map_err(unavailable)?;
            rows.flatten().collect()
        };
        let kv_opens = kv_rows.iter().any(|(k, blob)| store.sealer().open(&format!("kv:{k}"), blob).is_ok());
        stored += kv_rows.len();
        if stored > 0 && state.facts.is_empty() && state.cards.is_empty() && state.rules.is_empty() && !kv_opens {
            // 一条都解不开：密钥不是这份数据的。显示为错误，绝不当作没有记忆（V5）。
            return Err(AppError::new(ErrorCode::MemoryKeyMissing));
        }
        Ok(Self { store, pkey, state: Mutex::new(state) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seal<T: Serialize + ?Sized>(&self, aad: &str, value: &T) -> AppResult<Vec<u8>> {
        self.store.sealer().seal_json(aad, value).map_err(vault)
    }

    // 卡片 ------------------------------------------------------------------
    pub fn card(&self, mid: &str) -> Option<Value> {
        self.state().cards.get(mid).cloned()
    }

    /// 有卡片的邮件 id（一份快照：之后写进来的不在里面）。
    pub fn card_ids(&self) -> Vec<String> {
        self.state().cards.keys().cloned().collect()
    }

    pub fn has_card(&self, mid: &str) -> bool {
        self.state().cards.contains_key(mid)
    }

    pub fn put_card(&self, mid: &str, card: &Value) -> AppResult<()> {
        let blob = self.seal(&format!("card:{mid}"), card)?;
        let mut state = self.state();
        self.store
            .db()
            .execute("INSERT OR REPLACE INTO cards VALUES (?1, ?2, ?3)", params![mid, hy_core::id::unix_now(), blob])
            .map_err(unavailable)?;
        state.cards.insert(mid.into(), card.clone());
        Ok(())
    }

    /// 删掉邮件已不在（keep 为假）且超过 CARD_DAYS 的卡片。→ 删了几张
    /// keep 在不持锁时调用（它可能去读邮件缓存）。
    pub fn drop_cards(&self, keep: &dyn Fn(&str) -> bool) -> AppResult<usize> {
        let cutoff = hy_core::id::unix_now() - CARD_DAYS * 86400.0;
        let candidates: Vec<String> = {
            let db = self.store.db();
            let mut stmt = db.prepare("SELECT mid FROM cards WHERE at < ?1").map_err(unavailable)?;
            let rows = stmt.query_map(params![cutoff], |r| r.get::<_, String>(0)).map_err(unavailable)?;
            rows.flatten().collect()
        };
        let old: Vec<String> = candidates.into_iter().filter(|mid| !keep(mid)).collect();
        if old.is_empty() {
            return Ok(0);
        }
        let mut state = self.state();
        let mut db = self.store.db();
        let tx = db.transaction().map_err(unavailable)?;
        let mut gone = Vec::new();
        for mid in old {
            // 期间又写过的卡片（at 已更新）不删。
            if tx.execute("DELETE FROM cards WHERE mid=?1 AND at < ?2", params![mid, cutoff]).map_err(unavailable)? > 0
            {
                gone.push(mid);
            }
        }
        tx.commit().map_err(unavailable)?;
        for mid in &gone {
            state.cards.remove(mid);
        }
        Ok(gone.len())
    }

    // 纠正规则 ----------------------------------------------------------------
    pub fn rules(&self) -> Vec<Value> {
        self.state().rules.values().cloned().collect()
    }

    /// 规则必须有字符串 `id`。
    pub fn put_rule(&self, rule: &Value) -> AppResult<()> {
        let id = rule
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::new(ErrorCode::MemoryUnavailable))?
            .to_owned();
        let blob = self.seal(&format!("rule:{id}"), rule)?;
        let mut state = self.state();
        self.store
            .db()
            .execute("INSERT OR REPLACE INTO rules VALUES (?1, ?2)", params![id, blob])
            .map_err(unavailable)?;
        state.rules.insert(id, rule.clone());
        Ok(())
    }

    pub fn delete_rule(&self, rule_id: &str) -> AppResult<()> {
        let mut state = self.state();
        self.store.db().execute("DELETE FROM rules WHERE id=?1", params![rule_id]).map_err(unavailable)?;
        state.rules.remove(rule_id);
        Ok(())
    }

    // 工作事实 ----------------------------------------------------------------
    /// 项目名的键（明文列 pkey）：HMAC-SHA256(项目键, 小写项目名) 的前 32 个十六进制字符。
    pub fn project_key(&self, project: &str) -> String {
        hmac_sha256(&self.pkey, project.to_lowercase().as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
    }

    pub fn facts(&self) -> BTreeMap<String, Fact> {
        self.state().facts.clone()
    }

    pub fn put_fact(&self, fact: &Fact) -> AppResult<()> {
        let blob = self.seal(&format!("fact:{}", fact.id), fact)?;
        let pkey = self.project_key(&fact.project);
        let mut state = self.state();
        self.store
            .db()
            .execute(
                "INSERT OR REPLACE INTO facts VALUES (?1, ?2, ?3, ?4, ?5)",
                params![fact.id, pkey, fact.state, hy_core::id::unix_now(), blob],
            )
            .map_err(unavailable)?;
        state.facts.insert(fact.id.clone(), fact.clone());
        Ok(())
    }

    // 小设置（kv：profile、notes、projects…）--------------------------------------
    /// 没有这个键或解不开时为 None（与原系统相同：坏的设置当作没有）。
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.store.kv_get(key).ok().flatten()
    }

    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> AppResult<()> {
        self.store.kv_set(key, value).map_err(vault)
    }

    /// 清除理解与记忆：这个账号的所有卡片、规则、事实和设置。
    pub fn clear(&self) -> AppResult<()> {
        let mut state = self.state();
        let mut db = self.store.db();
        let tx = db.transaction().map_err(unavailable)?;
        tx.execute_batch("DELETE FROM cards; DELETE FROM rules; DELETE FROM kv; DELETE FROM facts;")
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        *state = State::default();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hmac_matches_rfc_4231() {
        let mac = super::hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }
}
