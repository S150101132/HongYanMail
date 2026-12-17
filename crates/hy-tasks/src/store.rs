//! 加密的任务库：任务表的正式记录（与邮件缓存不同，永不丢弃、不从服务器重建）。原系统 `tasks/store.py`。
//!
//! 与邮件缓存同一方案（hy-vault）：SQLite 只存 AES-GCM 密文（记录身份作 AAD），密钥由 DPAPI 保护，写入落盘强度 FULL。
//! 所有任务解密后留在内存（几百行）。每次修改是一个事务，提交前把写进去的读回来比对。

use crate::rules::Task;
use hy_core::{AppError, AppResult, ErrorCode};
use hy_vault::{Durability, Protector, Store, VaultError};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS tasks(id INTEGER PRIMARY KEY, rev INTEGER NOT NULL, blob BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT, eid TEXT NOT NULL, task_id INTEGER NOT NULL, at REAL NOT NULL, review TEXT NOT NULL, blob BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS links(id INTEGER PRIMARY KEY AUTOINCREMENT, lid TEXT NOT NULL, task_id INTEGER NOT NULL, review TEXT NOT NULL, blob BLOB NOT NULL);
CREATE INDEX IF NOT EXISTS events_task ON events(task_id, seq);
CREATE INDEX IF NOT EXISTS links_task ON links(task_id);";
/// accepted：执行过的 AI 建议。
pub const REVIEWS: [&str; 4] = ["confirmed", "pending", "rejected", "accepted"];

#[derive(Default)]
struct State {
    tasks: BTreeMap<i64, Task>,
    revs: BTreeMap<i64, i64>,
}

/// 一次提交（一个事务）。
#[derive(Clone, Debug, Default)]
pub struct Commit {
    /// 要写的完整任务。
    pub tasks: Vec<Task>,
    /// （任务编号，review，事件）。
    pub events: Vec<(i64, String, Value)>,
    /// （事件 seq，review）。
    pub reviews: Vec<(i64, String)>,
    /// 关联：必须有 `task`；`id` 缺省时新建。
    pub links: Vec<Value>,
    /// 要删的关联 id。
    pub unlink: Vec<String>,
    pub kv: Vec<(String, Value)>,
    /// 调用方读到的版本 {任务编号: rev}；不一致时 `TASK_CONFLICT`。
    pub expect: BTreeMap<i64, i64>,
    /// 从空开始（导入或恢复）。
    pub replace: bool,
}

/// 一条事件：（seq，review，事件内容加上 `task`）。
pub type Event = (i64, String, Value);

pub struct TaskStore {
    store: Store,
    state: Mutex<State>,
}

impl std::fmt::Debug for TaskStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskStore").field("path", &self.store.path()).finish_non_exhaustive()
    }
}

fn locked<E>(_: E) -> AppError {
    AppError::new(ErrorCode::TaskStoreLocked)
}

fn failed<E>(_: E) -> AppError {
    AppError::new(ErrorCode::TaskVerifyFailed)
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::TaskInvalid)
}

fn with(mut value: Value, extra: &[(&str, Value)]) -> Value {
    if let Some(o) = value.as_object_mut() {
        for (k, v) in extra {
            o.insert((*k).into(), v.clone());
        }
    }
    value
}

impl TaskStore {
    /// 没有密钥却有数据、或任何一条任务解不开：`TASK_STORE_LOCKED`（正式记录从不悄悄跳过）。
    pub fn open(path: &Path, protector: &dyn Protector) -> AppResult<Self> {
        let store = Store::open(path, protector, Durability::Full, SCHEMA)
            .map_err(|e: VaultError| AppError::new(e.code(ErrorCode::TaskStoreLocked)))?;
        let mut state = State::default();
        {
            let db = store.db();
            let mut stmt = db.prepare("SELECT id, rev, blob FROM tasks").map_err(locked)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Vec<u8>>(2)?)))
                .map_err(locked)?;
            for row in rows {
                let (id, rev, blob) = row.map_err(locked)?;
                let task: Task = store.sealer().open_json(&format!("task:{id}"), &blob).map_err(locked)?;
                state.tasks.insert(id, task);
                state.revs.insert(id, rev);
            }
        }
        Ok(Self { store, state: Mutex::new(state) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn path(&self) -> &Path {
        self.store.path()
    }

    // 读 ----------------------------------------------------------------------
    pub fn tasks(&self) -> BTreeMap<i64, Task> {
        self.state().tasks.clone()
    }

    pub fn task(&self, id: i64) -> Option<Task> {
        self.state().tasks.get(&id).cloned()
    }

    pub fn rev(&self, id: i64) -> Option<i64> {
        self.state().revs.get(&id).copied()
    }

    fn read_events(&self, sql: &str, args: &[rusqlite::types::Value]) -> AppResult<Vec<Event>> {
        let db = self.store.db();
        let mut stmt = db.prepare(sql).map_err(locked)?;
        let rows = stmt
            .query_map(params_from_iter(args.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                ))
            })
            .map_err(locked)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, eid, tid, review, blob) = row.map_err(locked)?;
            let event: Value = self.store.sealer().open_json(&format!("event:{tid}:{eid}"), &blob).map_err(locked)?;
            out.push((seq, review, with(event, &[("task", Value::from(tid))])));
        }
        Ok(out)
    }

    /// 一条任务或全部的事件，最早的在前；review 只要那个状态的。
    pub fn events(&self, task_id: Option<i64>, review: Option<&str>) -> AppResult<Vec<Event>> {
        let (mut wheres, mut args): (Vec<&str>, Vec<rusqlite::types::Value>) = (Vec::new(), Vec::new());
        if let Some(t) = task_id {
            wheres.push("task_id=?");
            args.push(t.into());
        }
        if let Some(r) = review.filter(|r| !r.is_empty()) {
            wheres.push("review=?");
            args.push(r.to_owned().into());
        }
        let filter = if wheres.is_empty() { String::new() } else { format!(" WHERE {}", wheres.join(" AND ")) };
        self.read_events(&format!("SELECT seq, eid, task_id, review, blob FROM events{filter} ORDER BY seq"), &args)
    }

    pub fn events_by_seq(&self, seqs: &[i64]) -> AppResult<Vec<Event>> {
        let mut out = Vec::new();
        for seq in seqs {
            out.extend(
                self.read_events("SELECT seq, eid, task_id, review, blob FROM events WHERE seq=?", &[(*seq).into()])?,
            );
        }
        Ok(out)
    }

    pub fn event(&self, seq: i64) -> AppResult<Option<Event>> {
        Ok(self.events_by_seq(&[seq])?.into_iter().next())
    }

    pub fn pending_count(&self) -> AppResult<i64> {
        self.store
            .db()
            .query_row("SELECT COUNT(*) FROM events WHERE review='pending'", [], |r| r.get(0))
            .map_err(locked)
    }

    /// 关联：内容加上 `id`（lid）、`task`、`review`。
    pub fn links(&self, task_id: Option<i64>) -> AppResult<Vec<Value>> {
        let db = self.store.db();
        let (sql, args): (&str, Vec<i64>) = match task_id {
            Some(t) => ("SELECT lid, task_id, review, blob FROM links WHERE task_id=?1 ORDER BY id", vec![t]),
            None => ("SELECT lid, task_id, review, blob FROM links ORDER BY id", vec![]),
        };
        let mut stmt = db.prepare(sql).map_err(locked)?;
        let rows = stmt
            .query_map(params_from_iter(args.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, Vec<u8>>(3)?))
            })
            .map_err(locked)?;
        let mut out = Vec::new();
        for row in rows {
            let (lid, tid, review, blob) = row.map_err(locked)?;
            let link: Value = self.store.sealer().open_json(&format!("link:{tid}:{lid}"), &blob).map_err(locked)?;
            out.push(with(
                link,
                &[("id", Value::from(lid)), ("task", Value::from(tid)), ("review", Value::from(review))],
            ));
        }
        Ok(out)
    }

    pub fn get(&self, key: &str) -> AppResult<Option<Value>> {
        self.store.kv_get(key).map_err(locked)
    }

    pub fn set(&self, key: &str, value: Value) -> AppResult<()> {
        self.commit(Commit { kv: vec![(key.into(), value)], ..Commit::default() })
    }

    // 写 ----------------------------------------------------------------------
    /// 一个事务；写进去的任务在 COMMIT 前读回比对，不一致时 `TASK_VERIFY_FAILED` 并回滚。
    pub fn commit(&self, c: Commit) -> AppResult<()> {
        let sealer = self.store.sealer();
        let mut state = self.state();
        if c.expect.iter().any(|(id, rev)| state.revs.get(id) != Some(rev)) {
            return Err(AppError::new(ErrorCode::TaskConflict));
        }
        let mut revs = if c.replace { BTreeMap::new() } else { state.revs.clone() };
        let mut db = self.store.db();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(failed)?;
        if c.replace {
            tx.execute_batch("DELETE FROM tasks; DELETE FROM events; DELETE FROM links;").map_err(failed)?;
        }
        let mut written: BTreeMap<i64, Value> = BTreeMap::new();
        for task in &c.tasks {
            let rev = revs.get(&task.id).copied().unwrap_or(0) + 1;
            revs.insert(task.id, rev);
            let value = serde_json::to_value(task).map_err(failed)?;
            let blob = sealer.seal_json(&format!("task:{}", task.id), &value).map_err(failed)?;
            tx.execute("INSERT OR REPLACE INTO tasks VALUES (?1, ?2, ?3)", params![task.id, rev, blob])
                .map_err(failed)?;
            written.insert(task.id, value);
        }
        let now = hy_core::id::unix_now();
        for (task_id, review, event) in &c.events {
            let eid = hy_core::id::random_hex(16);
            let mut body = Map::new();
            body.insert("at".into(), Value::from(now));
            for (k, v) in event.as_object().into_iter().flatten().filter(|(k, _)| *k != "task") {
                body.insert(k.clone(), v.clone());
            }
            let at = event.get("at").and_then(Value::as_f64).filter(|a| *a != 0.0).unwrap_or(now);
            let blob = sealer.seal_json(&format!("event:{task_id}:{eid}"), &body).map_err(failed)?;
            tx.execute(
                "INSERT INTO events(eid, task_id, at, review, blob) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![eid, task_id, at, review, blob],
            )
            .map_err(failed)?;
        }
        for (seq, review) in &c.reviews {
            if !REVIEWS.contains(&review.as_str()) {
                return Err(invalid());
            }
            tx.execute("UPDATE events SET review=?1 WHERE seq=?2", params![review, seq]).map_err(failed)?;
        }
        for link in &c.links {
            let task_id = link.get("task").and_then(Value::as_i64).ok_or_else(invalid)?;
            let lid = link
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map_or_else(|| hy_core::id::random_hex(16), str::to_owned);
            let review = link.get("review").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("confirmed");
            let body: Map<String, Value> = link
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| !["id", "task", "review"].contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let blob = sealer.seal_json(&format!("link:{task_id}:{lid}"), &body).map_err(failed)?;
            tx.execute(
                "INSERT INTO links(lid, task_id, review, blob) VALUES (?1, ?2, ?3, ?4)",
                params![lid, task_id, review, blob],
            )
            .map_err(failed)?;
        }
        for lid in &c.unlink {
            tx.execute("DELETE FROM links WHERE lid=?1", params![lid]).map_err(failed)?;
        }
        for (key, value) in &c.kv {
            let blob = sealer.seal_json(&format!("kv:{key}"), value).map_err(failed)?;
            tx.execute("INSERT OR REPLACE INTO kv VALUES (?1, ?2)", params![key, blob]).map_err(failed)?;
        }
        for (id, value) in &written {
            // 读回这个事务写的。
            let (rev, blob): (i64, Vec<u8>) = tx
                .query_row("SELECT rev, blob FROM tasks WHERE id=?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(failed)?;
            let back: Value = sealer.open_json(&format!("task:{id}"), &blob).map_err(failed)?;
            if Some(&rev) != revs.get(id) || &back != value {
                return Err(failed(()));
            }
        }
        tx.commit().map_err(failed)?;
        if c.replace {
            state.tasks.clear();
        }
        for task in c.tasks {
            state.tasks.insert(task.id, task);
        }
        state.revs = revs;
        Ok(())
    }

    /// 新连接从文件读到的每条任务（保存后的核验）。
    pub fn on_disk(&self) -> AppResult<BTreeMap<i64, (i64, Task)>> {
        let db = Connection::open(self.store.path()).map_err(failed)?;
        let mut stmt = db.prepare("SELECT id, rev, blob FROM tasks").map_err(failed)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Vec<u8>>(2)?)))
            .map_err(failed)?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (id, rev, blob) = row.map_err(failed)?;
            out.insert(id, (rev, self.store.sealer().open_json(&format!("task:{id}"), &blob).map_err(failed)?));
        }
        Ok(out)
    }

    /// 备份到 target（库文件和它的 .key）：先写临时文件，再换名替换，半截的备份不会盖掉旧的。
    pub fn backup(&self, target: &Path) -> AppResult<()> {
        let io = failed::<std::io::Error>;
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let partial = PathBuf::from(format!("{}.partial", target.display()));
        let _ = std::fs::remove_file(&partial);
        {
            let _state = self.state();
            self.store.db().execute("VACUUM INTO ?1", params![partial.to_string_lossy()]).map_err(failed)?;
        }
        std::fs::rename(&partial, target).map_err(io)?;
        let key = std::fs::read(hy_vault::key_path(self.store.path())).map_err(io)?;
        std::fs::write(hy_vault::key_path(target), key).map_err(io)
    }

    /// 有没有这个 kv 键（读不出时当作没有）。
    pub fn has(&self, key: &str) -> bool {
        self.store
            .db()
            .query_row("SELECT 1 FROM kv WHERE k=?1", params![key], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }
}
