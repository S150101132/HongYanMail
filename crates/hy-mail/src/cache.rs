//! 本机邮件缓存：秒开、离线阅读和本地搜索（原 `app/cache.py`）。
//!
//! 库里只有密文（`hy-vault`）；摘要明文只在内存里，用来列表和搜索。表结构、关联数据和行的 JSON
//! 与原系统一致，原缓存库直接打开。

use hy_core::mail_time;
use hy_core::model::{MessageSummary, is_true_flag};
use hy_core::search::{Row as FilterRow, SearchFilters};
use hy_vault::{Durability, Protector, Store, VaultError, VaultResult};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// 正文缓存上限；超出后按最近使用时间删到八成。
pub const BODY_BUDGET: i64 = 300 * 1024 * 1024;
/// 打开正文时刷新使用时间的最小间隔（秒），避免每次读都写库。
const ATIME_STEP: f64 = 300.0;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS messages(mid TEXT PRIMARY KEY, fid TEXT, ts REAL, blob BLOB);
CREATE TABLE IF NOT EXISTS bodies(mid TEXT PRIMARY KEY, size INTEGER, at REAL, blob BLOB);
CREATE INDEX IF NOT EXISTS messages_fid ON messages(fid, ts);";

/// 列表里的一行（也是缓存里存的 JSON）。共享邮箱的行带 `mailbox`，`id`/`fid` 写成 `x@box`。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Row {
    pub id: String,
    pub fid: String,
    pub subject: String,
    pub from: String,
    pub from_name: String,
    pub from_email: String,
    pub to: String,
    /// 服务器的存储时间文本（mail_time）。
    pub date: String,
    /// Unix 秒，排序用；没有日期为 0。
    pub ts: f64,
    pub preview: String,
    pub size: Option<i64>,
    pub flags: BTreeMap<String, bool>,
    /// 定时发送时刻（Unix 毫秒）。
    pub schedule_at: Option<i64>,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<String>,
    /// 旧数据里其余的键原样保留。
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Row {
    pub fn from_summary(item: &MessageSummary) -> Self {
        let sender = hy_core::address::parse_list(&item.sender).into_iter().next().unwrap_or_default();
        let from_name = [&sender.name, &sender.address, &item.sender]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_default();
        Self {
            id: item.remote_id.clone(),
            fid: item.folder_id.clone(),
            subject: item.subject.clone(),
            from: item.sender.clone(),
            from_name,
            from_email: sender.address,
            to: item.recipients.clone(),
            date: item.date_text.clone(),
            ts: date_ts(&item.date_text),
            preview: item.preview.clone(),
            size: item.size,
            flags: item.flags.iter().map(|(k, v)| (k.clone(), is_true_flag(Some(v)))).collect(),
            schedule_at: item.schedule_at.as_deref().and_then(schedule_ms),
            tags: item.tags.clone(),
            mailbox: None,
            extra: Map::new(),
        }
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.get(name).copied().unwrap_or(false)
    }

    /// 高级搜索条件看到的视图。
    pub fn filter_view(&self) -> FilterRow<'_> {
        FilterRow {
            from: &self.from,
            to: &self.to,
            subject: &self.subject,
            ts: self.ts as i64,
            folder_id: &self.fid,
            attached: self.flag("attached"),
            read: self.flag("read"),
            flagged: self.flag("flagged"),
        }
    }
}

/// 存储时间文本 → Unix 秒（与电脑时区无关）；没有为 0。
pub fn date_ts(text: &str) -> f64 {
    mail_time::moment(text).map_or(0.0, |m| m.timestamp() as f64)
}

fn schedule_ms(iso: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%SZ").ok().map(|t| t.and_utc().timestamp_millis())
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

#[derive(Default)]
struct State {
    rows: HashMap<String, Row>,
    /// 每个文件夹按时间倒序的 id（惰性建立，改动后作废）。
    by_fid: HashMap<String, Vec<String>>,
    /// 搜索用的小写文本（惰性）。
    hay: HashMap<String, String>,
    body_ids: HashSet<String>,
    body_total: Option<i64>,
    body_atime: HashMap<String, f64>,
}

impl State {
    fn folder_ids(&mut self, fid: &str) -> &[String] {
        if !self.by_fid.contains_key(fid) {
            let mut ids: Vec<(&String, f64)> =
                self.rows.values().filter(|r| r.fid == fid).map(|r| (&r.id, r.ts)).collect();
            ids.sort_by(|a, b| b.1.total_cmp(&a.1));
            let ids = ids.into_iter().map(|(id, _)| id.clone()).collect();
            self.by_fid.insert(fid.to_owned(), ids);
        }
        self.by_fid.get(fid).map_or(&[], Vec::as_slice)
    }

    fn forget(&mut self, mid: &str) -> Option<Row> {
        self.hay.remove(mid);
        let prev = self.rows.remove(mid);
        if let Some(prev) = &prev {
            self.by_fid.remove(&prev.fid);
        }
        prev
    }
}

/// 一个账号的本机缓存。所有方法可从多个线程调用。
pub struct MailCache {
    store: Store,
    state: Mutex<State>,
}

impl std::fmt::Debug for MailCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailCache").field("path", &self.store.path()).finish_non_exhaustive()
    }
}

fn io<E>(_: E) -> VaultError {
    VaultError::Io
}

impl MailCache {
    /// 打开（或新建）缓存库。读不开的行跳过，下次同步会重新取到。
    pub fn open(path: &Path, protector: &dyn Protector) -> VaultResult<Self> {
        let store = Store::open(path, protector, Durability::Normal, SCHEMA)?;
        let mut state = State::default();
        {
            let db = store.db();
            let mut stmt = db.prepare("SELECT mid, blob FROM messages").map_err(io)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).map_err(io)?;
            for (mid, blob) in rows.flatten() {
                if let Ok(row) = store.sealer().open_json::<Row>(&mid, &blob) {
                    state.rows.insert(mid, row);
                }
            }
            let mut stmt = db.prepare("SELECT mid FROM bodies").map_err(io)?;
            state.body_ids = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(io)?.flatten().collect();
        }
        Ok(Self { store, state: Mutex::new(state) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_row(&self, row: &Row) -> VaultResult<()> {
        let blob = self.store.sealer().seal_json(&row.id, row)?;
        self.store
            .db()
            .execute("INSERT OR REPLACE INTO messages VALUES (?1,?2,?3,?4)", params![row.id, row.fid, row.ts, blob])
            .map(drop)
            .map_err(io)
    }

    // ------------------------------------------------------------ 摘要

    /// 存一页服务器摘要。完整的第一页还会删掉文件夹最新一段里服务器已经没有的行（移走或删除的）。
    pub fn put_summaries(&self, fid: &str, rows: &[Row], window_complete: bool) -> VaultResult<()> {
        let mut state = self.state();
        let stale: Vec<String> = if window_complete {
            let ids: HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
            let oldest = rows.iter().map(|r| r.ts).reduce(f64::min);
            let known: Vec<String> = state.folder_ids(fid).to_vec();
            known
                .into_iter()
                .filter(|id| !ids.contains(id.as_str()))
                .filter(|id| oldest.is_none_or(|o| state.rows.get(id).is_some_and(|r| r.ts >= o)))
                .collect()
        } else {
            Vec::new()
        };
        let changed: Vec<&Row> = rows.iter().filter(|r| state.rows.get(&r.id) != Some(r)).collect();
        if stale.is_empty() && changed.is_empty() {
            return Ok(());
        }
        let sealed: Vec<(&Row, Vec<u8>)> =
            changed.iter().map(|r| Ok((*r, self.store.sealer().seal_json(&r.id, r)?))).collect::<VaultResult<_>>()?;
        {
            let mut db = self.store.db();
            let tx = db.transaction().map_err(io)?;
            for mid in &stale {
                tx.execute("DELETE FROM messages WHERE mid=?1", params![mid]).map_err(io)?;
            }
            for (row, blob) in &sealed {
                tx.execute("INSERT OR REPLACE INTO messages VALUES (?1,?2,?3,?4)", params![row.id, fid, row.ts, blob])
                    .map_err(io)?;
            }
            tx.commit().map_err(io)?;
        }
        for mid in &stale {
            state.forget(mid);
        }
        state.by_fid.remove(fid);
        for row in changed {
            if let Some(prev) = state.forget(&row.id) {
                state.by_fid.remove(&prev.fid);
            }
            state.by_fid.remove(&row.fid);
            state.rows.insert(row.id.clone(), row.clone());
        }
        Ok(())
    }

    /// 一个文件夹的一页（时间倒序）和总数。
    pub fn summaries(&self, fid: &str, offset: usize, limit: usize, unread_only: bool) -> (Vec<Row>, usize) {
        let mut state = self.state();
        let ids = state.folder_ids(fid).to_vec();
        let rows: Vec<&Row> =
            ids.iter().filter_map(|id| state.rows.get(id)).filter(|r| !unread_only || !r.flag("read")).collect();
        let total = rows.len();
        (rows.into_iter().skip(offset).take(limit).cloned().collect(), total)
    }

    pub fn summary(&self, mid: &str) -> Option<Row> {
        self.state().rows.get(mid).cloned()
    }

    pub fn known_ids(&self, fid: &str) -> Vec<String> {
        self.state().folder_ids(fid).to_vec()
    }

    /// 改一行（标记、移动、标签、定时）。没有这行时什么都不做。
    pub fn modify(&self, mid: &str, change: impl FnOnce(&mut Row)) -> VaultResult<()> {
        let mut state = self.state();
        let Some(mut row) = state.rows.get(mid).cloned() else { return Ok(()) };
        change(&mut row);
        row.id = mid.to_owned();
        self.write_row(&row)?;
        if let Some(prev) = state.forget(mid) {
            state.by_fid.remove(&prev.fid);
        }
        state.by_fid.remove(&row.fid);
        state.rows.insert(mid.to_owned(), row);
        Ok(())
    }

    pub fn remove(&self, mid: &str) -> VaultResult<()> {
        let mut state = self.state();
        self.store.db().execute("DELETE FROM messages WHERE mid=?1", params![mid]).map_err(io)?;
        state.forget(mid);
        Ok(())
    }

    /// 彻底删除的邮件：摘要和正文都不留。
    pub fn purge(&self, mid: &str) -> VaultResult<()> {
        let mut state = self.state();
        {
            let db = self.store.db();
            db.execute("DELETE FROM messages WHERE mid=?1", params![mid]).map_err(io)?;
            db.execute("DELETE FROM bodies WHERE mid=?1", params![mid]).map_err(io)?;
        }
        state.forget(mid);
        if state.body_ids.remove(mid) {
            state.body_atime.remove(mid);
            state.body_total = None;
        }
        Ok(())
    }

    /// 忘掉不再共享给本人的邮箱的行和正文。`revoked` 是取消了的邮箱 id：
    /// 它们的正文按 `@box` 后缀删除，摘要行已不在的正文也不会留下。
    pub fn drop_mailboxes(&self, keep: &HashSet<String>, revoked: &[String]) -> VaultResult<()> {
        let mut state = self.state();
        let mut gone: Vec<String> = state
            .rows
            .values()
            .filter(|r| r.mailbox.as_ref().is_some_and(|b| !keep.contains(b)))
            .map(|r| r.id.clone())
            .collect();
        // 正文按所属邮箱判断（邮箱 id 可能互为后缀，取最长匹配），只删取消了的邮箱的。
        let known: Vec<&str> = keep.iter().map(String::as_str).chain(revoked.iter().map(String::as_str)).collect();
        gone.extend(
            state
                .body_ids
                .iter()
                .filter(|m| {
                    crate::folders::locate(m, known.iter().copied())
                        .1
                        .is_some_and(|b| revoked.contains(&b) && !keep.contains(&b))
                })
                .cloned(),
        );
        gone.sort();
        gone.dedup();
        if gone.is_empty() {
            return Ok(());
        }
        {
            let mut db = self.store.db();
            let tx = db.transaction().map_err(io)?;
            for mid in &gone {
                tx.execute("DELETE FROM messages WHERE mid=?1", params![mid]).map_err(io)?;
                tx.execute("DELETE FROM bodies WHERE mid=?1", params![mid]).map_err(io)?;
            }
            tx.commit().map_err(io)?;
        }
        for mid in &gone {
            state.forget(mid);
            state.body_ids.remove(mid);
            state.body_atime.remove(mid);
        }
        state.body_total = None;
        Ok(())
    }

    /// 本人邮件中含全部词的行，时间倒序。`filters` 给出时是额外条件，此时空查询列出全部命中。
    pub fn search(&self, query: &str, limit: usize, filters: Option<&SearchFilters>) -> Vec<Row> {
        let terms: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
        if terms.is_empty() && filters.is_none() {
            return Vec::new();
        }
        let mut state = self.state();
        let State { rows, hay, .. } = &mut *state;
        let mut hits: Vec<&Row> = rows
            .values()
            .filter(|r| r.mailbox.is_none())
            .filter(|r| {
                terms.is_empty() || {
                    let text = hay
                        .entry(r.id.clone())
                        .or_insert_with(|| format!("{} {} {} {}", r.subject, r.from, r.to, r.preview).to_lowercase());
                    terms.iter().all(|t| text.contains(t.as_str()))
                }
            })
            .filter(|r| filters.is_none_or(|f| f.matches(query, &r.filter_view())))
            .collect();
        hits.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        hits.into_iter().take(limit).cloned().collect()
    }

    /// 满足条件的全部行（会话、理解层、在等别人等按需筛选）。
    pub fn matching(&self, predicate: impl Fn(&Row) -> bool) -> Vec<Row> {
        self.state().rows.values().filter(|r| predicate(r)).cloned().collect()
    }

    /// 每行的往来信息（发件人、收件人、文件夹、时间），供“最近联系人”索引用；第一项是行数。
    pub fn addresses(&self) -> (usize, Vec<(String, String, String, f64)>) {
        let state = self.state();
        // 只算自己的邮箱：共享邮箱的邮件（含它的垃圾箱）不进个人往来。
        let rows = state
            .rows
            .values()
            .filter(|r| r.mailbox.is_none())
            .map(|r| (r.from.clone(), r.to.clone(), r.fid.clone(), r.ts))
            .collect();
        (state.rows.len(), rows)
    }

    pub fn len(&self) -> usize {
        self.state().rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    // ------------------------------------------------------------ 正文

    /// 缓存的原始邮件；读不开的删掉（下次重新下载）。
    pub fn get_body(&self, mid: &str) -> VaultResult<Option<Vec<u8>>> {
        let mut state = self.state();
        if !state.body_ids.contains(mid) {
            return Ok(None);
        }
        let found: Option<(Vec<u8>, i64)> = self
            .store
            .db()
            .query_row("SELECT blob, size FROM bodies WHERE mid=?1", params![mid], |r| {
                Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0)))
            })
            .optional()
            .map_err(io)?;
        let Some((blob, size)) = found else {
            state.body_ids.remove(mid);
            return Ok(None);
        };
        match self.store.sealer().open(&format!("body:{mid}"), &blob) {
            Ok(data) => {
                let at = now();
                if at - state.body_atime.get(mid).copied().unwrap_or(0.0) > ATIME_STEP {
                    state.body_atime.insert(mid.to_owned(), at);
                    self.store.db().execute("UPDATE bodies SET at=?1 WHERE mid=?2", params![at, mid]).map_err(io)?;
                }
                Ok(Some(data))
            }
            Err(_) => {
                state.body_ids.remove(mid);
                state.body_atime.remove(mid);
                if let Some(total) = state.body_total.as_mut() {
                    *total = (*total - size).max(0);
                }
                self.store.db().execute("DELETE FROM bodies WHERE mid=?1", params![mid]).map_err(io)?;
                Ok(None)
            }
        }
    }

    /// 是否缓存了正文（不解密）。
    pub fn has_body(&self, mid: &str) -> bool {
        self.state().body_ids.contains(mid)
    }

    pub fn put_body(&self, mid: &str, raw: &[u8]) -> VaultResult<()> {
        let mut state = self.state();
        let blob = self.store.sealer().seal(&format!("body:{mid}"), raw)?;
        let db = self.store.db();
        let total = match state.body_total {
            Some(t) => t,
            None => db.query_row("SELECT COALESCE(SUM(size),0) FROM bodies", [], |r| r.get(0)).map_err(io)?,
        };
        let old: i64 = if state.body_ids.contains(mid) {
            db.query_row("SELECT size FROM bodies WHERE mid=?1", params![mid], |r| r.get::<_, Option<i64>>(0))
                .optional()
                .map_err(io)?
                .flatten()
                .unwrap_or(0)
        } else {
            0
        };
        let size = i64::try_from(raw.len()).unwrap_or(i64::MAX);
        let at = now();
        let mut total = (total - old + size).max(0);
        let mut evicted = Vec::new();
        let mut db = db;
        let tx = db.transaction().map_err(io)?;
        tx.execute("INSERT OR REPLACE INTO bodies VALUES (?1,?2,?3,?4)", params![mid, size, at, blob]).map_err(io)?;
        if total > BODY_BUDGET {
            // 最久没用的先删；刚放进去的这封不删（时钟回拨时它可能显得“最老”）。
            let oldest: Vec<(String, i64)> = {
                let mut stmt = tx.prepare("SELECT mid, size FROM bodies WHERE mid != ?1 ORDER BY at").map_err(io)?;
                stmt.query_map(params![mid], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))))
                    .map_err(io)?
                    .flatten()
                    .collect()
            };
            for (old_mid, old_size) in oldest {
                if total <= BODY_BUDGET * 4 / 5 {
                    break;
                }
                tx.execute("DELETE FROM bodies WHERE mid=?1", params![old_mid]).map_err(io)?;
                total = (total - old_size).max(0);
                evicted.push(old_mid);
            }
        }
        tx.commit().map_err(io)?;
        state.body_ids.insert(mid.to_owned());
        state.body_atime.insert(mid.to_owned(), at);
        for old_mid in evicted {
            state.body_ids.remove(&old_mid);
            state.body_atime.remove(&old_mid);
        }
        state.body_total = Some(total);
        Ok(())
    }

    // ------------------------------------------------------------ 小设置

    /// 加密的小设置（文件夹、身份、偏好……）。读不开时当作没有。
    pub fn get<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.store.kv_get(key).ok().flatten()
    }

    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> VaultResult<()> {
        self.store.kv_set(key, value)
    }
}
