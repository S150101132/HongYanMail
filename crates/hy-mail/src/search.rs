//! 搜索与会话。

use crate::cache::Row;
use crate::read::{Mail, lock, stored};
use hy_core::conversation::{conversation_key, is_skipped_role, thread_subject};
use hy_core::error::{AppResult, ErrorCode};
use hy_core::search::SearchFilters;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// 本机搜索最多返回的行数。
pub const LOCAL_LIMIT: usize = 200;
const SERVER_PAGE: i64 = 50;
/// 会话计数一次最多问这么多封。
const COUNT_LIMIT: usize = 500;

#[derive(Clone, Debug, Serialize)]
pub struct ServerSearch {
    pub rows: Vec<Row>,
    pub total: i64,
    /// 服务器执行了的条件名（协议层全部支持，所以本机不再二次筛选）。
    pub server: Vec<&'static str>,
    pub more: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Thread {
    pub key: String,
    pub rows: Vec<Row>,
}

fn filter_names(f: &SearchFilters) -> Vec<&'static str> {
    let mut names = Vec::new();
    for (on, name) in [
        (f.from.is_some(), "from"),
        (f.to.is_some(), "to"),
        (f.with.is_some(), "with"),
        (f.subject_only, "subjectOnly"),
        (f.since.is_some(), "since"),
        (f.until.is_some(), "until"),
        (f.folder.is_some(), "folder"),
        (f.attachment, "attachment"),
        (f.unread, "unread"),
        (f.flagged, "flagged"),
    ] {
        if on {
            names.push(name);
        }
    }
    names
}

impl Mail {
    /// 本机缓存里本人的邮件（共享邮箱不参与）。
    pub fn search_local(&self, query: &str, filters: &SearchFilters) -> Vec<Row> {
        self.cache.search(query, LOCAL_LIMIT, (!filters.is_empty()).then_some(filters))
    }

    pub fn search_server(&self, query: &str, offset: i64, filters: &SearchFilters) -> AppResult<ServerSearch> {
        let query = query.trim();
        if query.is_empty() && filters.is_empty() {
            return Err(ErrorCode::InvalidSearch.into());
        }
        let result = self.server.search(query, offset, SERVER_PAGE, filters)?;
        let rows: Vec<Row> = result.messages.iter().map(Row::from_summary).collect();
        let more = offset + i64::try_from(rows.len()).unwrap_or(0) < result.total;
        Ok(ServerSearch { rows, total: result.total, server: filter_names(filters), more })
    }

    /// 会话不跨入的文件夹 id（已删除、垃圾、草稿……），本人和共享邮箱都算。
    pub fn skipped_folders(&self) -> HashSet<String> {
        let own = lock(&self.folders).clone();
        let shared = lock(&self.shared).clone();
        own.iter()
            .chain(shared.iter().flat_map(|s| s.folders.iter()))
            .filter(|f| is_skipped_role(f.role.map(|r| r.as_str())))
            .map(|f| f.id.clone())
            .collect()
    }

    fn thread_rows(&self, mid: &str) -> (String, Option<String>, Vec<Row>) {
        let Some(row) = self.cache.summary(mid) else { return (String::new(), None, Vec::new()) };
        let key = conversation_key(&row.subject);
        let mailbox = row.mailbox.clone();
        if key.is_empty() {
            return (key, mailbox, vec![row]);
        }
        let skip = self.skipped_folders();
        if skip.contains(&row.fid) {
            return (String::new(), mailbox, vec![row]); // 已删除、垃圾里的邮件单独显示。
        }
        let rows = self
            .cache
            .matching(|r| r.mailbox == mailbox && !skip.contains(&r.fid) && conversation_key(&r.subject) == key);
        (key, mailbox, rows)
    }

    /// 每封列出的邮件所在会话在缓存里有几封（不联网）。
    pub fn thread_counts(&self, ids: &[String]) -> HashMap<String, usize> {
        let skip = self.skipped_folders();
        let mut counts: HashMap<(Option<String>, String), usize> = HashMap::new();
        for r in self.cache.matching(|r| !skip.contains(&r.fid)) {
            *counts.entry((r.mailbox.clone(), conversation_key(&r.subject))).or_default() += 1;
        }
        ids.iter()
            .take(COUNT_LIMIT)
            .filter_map(|mid| {
                let row = self.cache.summary(mid)?;
                let key = if skip.contains(&row.fid) { String::new() } else { conversation_key(&row.subject) };
                let n = if key.is_empty() { 1 } else { counts.get(&(row.mailbox, key)).copied().unwrap_or(1) };
                Some((mid.clone(), n))
            })
            .collect()
    }

    /// 会话的全部邮件，新的在前。先用缓存；本人邮件再按主题搜服务器补上没缓存的（比如没打开过的文件夹里的已发送）。
    /// 离线时返回缓存里的部分。
    pub fn thread(&self, mid: &str) -> AppResult<Thread> {
        let (key, mailbox, mut rows) = self.thread_rows(mid);
        if !key.is_empty() && mailbox.is_none() {
            let subject: String = thread_subject(&self.cache.summary(mid).map(|r| r.subject).unwrap_or_default())
                .chars()
                .take(200)
                .collect();
            let filters = SearchFilters { subject_only: true, ..SearchFilters::default() };
            let found = match self.server.search(&subject, 0, 100, &filters) {
                Ok(found) => Some(found),
                Err(e) if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) => return Err(e),
                Err(_) => None, // 离线：用缓存里的部分。
            };
            if let Some(found) = found {
                let fresh: Vec<Row> = found
                    .messages
                    .iter()
                    .map(Row::from_summary)
                    .filter(|r| conversation_key(&r.subject) == key && self.cache.summary(&r.id).is_none())
                    .collect();
                let fids: HashSet<String> = fresh.iter().map(|r| r.fid.clone()).collect();
                for fid in &fids {
                    let batch: Vec<Row> = fresh.iter().filter(|r| &r.fid == fid).cloned().collect();
                    self.cache.put_summaries(fid, &batch, false).map_err(stored)?;
                }
                if !fresh.is_empty() {
                    rows = self.thread_rows(mid).2;
                }
            }
        }
        rows.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        Ok(Thread { key, rows })
    }
}
