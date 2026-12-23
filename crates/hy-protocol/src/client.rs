//! 类型化的 Coremail 客户端：把服务器 JSON 变成领域值，校验每个响应的形状。
//!
//! 只做「一次服务器操作」这一层：写信流程编排、回复来源核对、内嵌图片这些用例逻辑在上层（hy-mail），
//! 这里不依赖 MIME 或写信模块（原适配器反向依赖 compose/mime 的问题在此消除）。

use crate::http::Client;
use crate::transport::{Func, Outcome, Session};
use hy_core::model::{Folder, FolderRole, MessagePage, MessageSummary, is_true_flag};
use hy_core::search::SearchFilters;
use hy_core::{AppError, AppResult, ErrorCode, address, mail_time, names};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

/// 收件箱、草稿箱、已删除、垃圾邮件的固定 id（部署实测）。
pub const INBOX: &str = "1";
pub const DRAFTS: &str = "2";
pub const TRASH: &str = "4";
pub const SPAM: &str = "5";
/// 列表每行附带的纯文本预览长度（实测可用）。
pub const SUMMARY_WINDOW: i64 = 120;
/// 服务器允许的文件夹嵌套层数（index.jsp maxFolderNestLevel）。
pub const MAX_FOLDER_DEPTH: usize = 5;
/// 一次批量操作最多的邮件数。
pub const BATCH_LIMIT: usize = 100;

/// 邮箱：用户自己的，或一个共享邮箱（`mboxa` = `'@' + id`）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mailbox(String);

impl Mailbox {
    pub fn own() -> Self {
        Self::default()
    }

    /// 页面送来的 `mboxa`；空串是自己的邮箱。格式不对时 `INVALID_MAIL_ACTION`。
    pub fn parse(mboxa: &str) -> AppResult<Self> {
        if mboxa.is_empty() {
            return Ok(Self::own());
        }
        let ok = mboxa.strip_prefix('@').is_some_and(|id| {
            (1..=200).contains(&id.chars().count()) && !id.chars().any(|c| c.is_whitespace() || "/?&#".contains(c))
        });
        if ok { Ok(Self(mboxa.to_owned())) } else { Err(ErrorCode::InvalidMailAction.into()) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_own(&self) -> bool {
        self.0.is_empty()
    }

    /// 加到 JSON 请求体里（webmail 在每个邮件接口的正文里带 mboxa）。
    pub(crate) fn extend(&self, mut payload: Value) -> Value {
        if !self.0.is_empty()
            && let Some(map) = payload.as_object_mut()
        {
            map.insert("mboxa".into(), Value::String(self.0.clone()));
        }
        payload
    }
}

/// 一个共享邮箱及本账号的权限。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SharedMailbox {
    pub id: String,
    pub email: String,
    pub name: String,
    pub send: bool,
    pub rw: bool,
    pub recallable: bool,
}

/// 搜索结果。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResult {
    pub messages: Vec<MessageSummary>,
    pub total: i64,
}

/// 已登录的 Coremail 客户端。
pub struct Coremail {
    session: Session,
    folder_ids: Mutex<HashMap<Mailbox, HashSet<String>>>,
    zone: Mutex<Option<chrono::FixedOffset>>,
    root_name: Mutex<Option<String>>,
}

impl std::fmt::Debug for Coremail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Coremail").field("session", &self.session).finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::InvalidResponse)
}

/// 网络类失败对只读请求重试，最多 3 次；写请求从不重试。
fn read_retry<T>(mut f: impl FnMut() -> AppResult<T>) -> AppResult<T> {
    let mut attempt = 0;
    loop {
        match f() {
            Err(e) if attempt < 2 && hy_core::error::NETWORK.contains(&e.code) => attempt += 1,
            other => return other,
        }
    }
}

/// 文件夹 id：数字时以数字发给服务器（服务器两种都收，webmail 发数字）。
pub(crate) fn fid_value(id: &str) -> Value {
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
        id.parse::<i64>().map_or_else(|_| Value::String(id.to_owned()), Value::from)
    } else {
        Value::String(id.to_owned())
    }
}

/// 只接受 1 至 12 位数字的文件夹 id（文件夹管理接口）。
fn numeric_fid(id: &str) -> AppResult<i64> {
    if (1..=12).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) {
        id.parse().map_err(|_| ErrorCode::InvalidFolder.into())
    } else {
        Err(ErrorCode::InvalidFolder.into())
    }
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items.iter().map(|x| text(Some(x))).collect::<Vec<_>>().join(", "),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub(crate) fn summary(item: &Map<String, Value>, folder_id: &str) -> MessageSummary {
    let flags = item.get("flags").and_then(Value::as_object).cloned().unwrap_or_default();
    let date = item.get("date").or_else(|| item.get("receivedDate"));
    let schedule_at = is_true_flag(flags.get("scheduleDelivery"))
        .then(|| mail_time::moment(&text(item.get("sentDate"))))
        .flatten()
        .map(|m| m.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string());
    let tags = match item.get("tag") {
        Some(Value::Array(t)) => t
            .iter()
            .filter_map(|x| match x {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) if n.is_i64() => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    MessageSummary {
        remote_id: text(item.get("id")),
        folder_id: folder_id.to_owned(),
        subject: text(item.get("subject")),
        sender: text(item.get("from")),
        date_text: text(date),
        flags,
        preview: text(item.get("summary")).chars().take(300).collect(),
        recipients: text(item.get("to")),
        size: item.get("size").and_then(Value::as_i64),
        schedule_at,
        tags,
    }
}

/// 服务器确认处理过的 id（`originalMsgInfos` 中出现的）。
fn confirmed(response: &Value, ids: &[String]) -> AppResult<Vec<String>> {
    let affected = response
        .get("originalMsgInfos")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::new(ErrorCode::MailUpdateUnconfirmed))?;
    let seen: HashSet<&str> = affected.iter().filter_map(|i| i.get("id").and_then(Value::as_str)).collect();
    Ok(ids.iter().filter(|i| seen.contains(i.as_str())).cloned().collect())
}

fn unique_ids(ids: &[String]) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let out: Vec<String> = ids.iter().filter(|i| seen.insert(i.as_str())).cloned().collect();
    if out.is_empty() || out.len() > BATCH_LIMIT || out.iter().any(String::is_empty) {
        return Err(ErrorCode::InvalidMailAction.into());
    }
    Ok(out)
}

impl Coremail {
    /// 登录并读一次文件夹列表作为已登录的证据（只有 sid 不算）。
    pub fn login(base_url: &str, uid: &str, password: &str, http: Arc<dyn Client>) -> AppResult<Self> {
        let session = Session::new(base_url, http)?;
        session.login(uid, password)?;
        let me = Self::over(session);
        match me.list_folders(&Mailbox::own()) {
            Ok(_) => Ok(me),
            Err(e) => {
                me.session.close();
                Err(match e.code {
                    ErrorCode::SessionExpired | ErrorCode::NotAuthenticated => ErrorCode::AuthRejected.into(),
                    _ => e,
                })
            }
        }
    }

    fn over(session: Session) -> Self {
        Self { session, folder_ids: Mutex::default(), zone: Mutex::default(), root_name: Mutex::default() }
    }

    /// 接着用上次的会话，不联网；它已失效时第一次请求答 `SESSION_EXPIRED`。记录不能用时 None。
    pub fn resume(base_url: &str, saved: &Value, http: Arc<dyn Client>) -> Option<Self> {
        let session = Session::new(base_url, http).ok()?;
        session.restore(saved).then(|| Self::over(session))
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// 登出：丢弃会话和按会话缓存的信息（包括账号时区）。
    pub fn close(&self) {
        self.session.close();
        lock(&self.folder_ids).clear();
        *lock(&self.zone) = None;
        *lock(&self.root_name) = None;
    }

    pub(crate) fn cached_root_name(&self) -> Option<String> {
        lock(&self.root_name).clone()
    }

    pub(crate) fn cache_root_name(&self, name: String) {
        *lock(&self.root_name) = Some(name);
    }

    pub(crate) fn read_call(&self, func: Func, payload: &Value) -> AppResult<Value> {
        read_retry(|| self.session.call(func, payload))
    }

    pub(crate) fn write(&self, func: Func, payload: &Value) -> AppResult<Value> {
        self.session.call(func, payload)
    }

    /// 文件夹树（拍平，子文件夹带上级 id）。`stats:true` 带回邮件数和未读数（只读实测）。
    pub fn list_folders(&self, mailbox: &Mailbox) -> AppResult<Vec<Folder>> {
        let response = self.read_call(Func::GetAllFolders, &mailbox.extend(json!({"stats": true})))?;
        let top = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        let mut out = Vec::new();
        // 子文件夹在上级的 children 里（2026-10-19 实测），本身没有上级 id 字段。
        let mut stack: Vec<(&Value, Option<String>, usize)> = top.iter().rev().map(|i| (i, None, 0)).collect();
        while let Some((item, parent, depth)) = stack.pop() {
            let obj = item.as_object().filter(|o| o.contains_key("id") && depth <= 10).ok_or_else(invalid)?;
            let id = text(obj.get("id"));
            let system = obj.get("flags").and_then(|f| f.get("system")) == Some(&Value::Bool(true));
            let declared =
                obj.get("role").or_else(|| obj.get("type")).and_then(Value::as_str).and_then(FolderRole::parse).filter(
                    |r| {
                        matches!(
                            r,
                            FolderRole::Inbox
                                | FolderRole::Sent
                                | FolderRole::Drafts
                                | FolderRole::Trash
                                | FolderRole::Spam
                        )
                    },
                );
            // 服务器不给角色；只认实测过的收件箱 id 和系统「已删除」，其余不猜。
            let fixed = match id.as_str() {
                INBOX => Some(FolderRole::Inbox),
                TRASH if system => Some(FolderRole::Trash),
                _ => None,
            };
            let role = declared.or(fixed);
            let counts = obj.get("stats").and_then(Value::as_object).cloned().unwrap_or_default();
            out.push(Folder { remote_id: id.clone(), name: text(obj.get("name")), role, counts, parent, system });
            if let Some(children) = obj.get("children").and_then(Value::as_array) {
                stack.extend(children.iter().rev().map(|c| (c, Some(id.clone()), depth + 1)));
            }
        }
        lock(&self.folder_ids).insert(mailbox.clone(), out.iter().map(|f| f.remote_id.clone()).collect());
        Ok(out)
    }

    fn has_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<bool> {
        if lock(&self.folder_ids).get(mailbox).is_some_and(|k| k.contains(folder_id)) {
            return Ok(true);
        }
        Ok(self.list_folders(mailbox)?.iter().any(|f| f.remote_id == folder_id))
    }

    /// 一页邮件（按日期倒序）。总数随这一页返回（K1）。
    pub fn list_messages(&self, folder_id: &str, offset: i64, limit: i64, mailbox: &Mailbox) -> AppResult<MessagePage> {
        if offset < 0 || !(1..=100).contains(&limit) {
            return Err(ErrorCode::InvalidPage.into());
        }
        let payload = mailbox.extend(json!({
            "fid": fid_value(folder_id), "start": offset, "limit": limit, "mode": "count", "order": "date", "desc": true,
            "returnTotal": true, "returnTag": true, "summaryWindowSize": SUMMARY_WINDOW,
        }));
        let response = self.read_call(Func::ListMessages, &payload)?;
        let (rows, total) = match response.get("var") {
            Some(Value::Object(v)) => (v.get("messages"), v.get("total")),
            other => (other, response.get("total")),
        };
        let rows = rows.and_then(Value::as_array).ok_or_else(invalid)?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let obj = row.as_object().filter(|o| o.get("id").is_some_and(Value::is_string)).ok_or_else(invalid)?;
            items.push(summary(obj, folder_id));
        }
        Ok(MessagePage { items, total: total.and_then(Value::as_i64).filter(|t| *t >= 0) })
    }

    /// 整封原始邮件；必须像一封邮件（有 From，且有 To/Subject/Message-ID/Date 之一）。
    pub fn fetch_mime(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        let raw = read_retry(|| self.session.get_message(message_id, mailbox.as_str()))?;
        let names = header_names(&raw);
        let has = |n: &str| names.iter().any(|h| h.eq_ignore_ascii_case(n));
        if !has("From") || !["To", "Subject", "Message-ID", "Date"].iter().any(|n| has(n)) {
            return Err(ErrorCode::MessageUnavailable.into());
        }
        Ok(raw)
    }

    /// 大邮件的结构（`readMessage markRead:false`：只列各部分，不带内容，也不标已读；2026-11-03 只读实测）。
    pub fn read_structure(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Map<String, Value>> {
        let response =
            self.read_call(Func::ReadMessage, &mailbox.extend(json!({"id": message_id, "markRead": false})))?;
        response.get("var").and_then(Value::as_object).cloned().ok_or_else(invalid)
    }

    /// 邮件的一个已解码部分。
    pub fn fetch_part(&self, message_id: &str, part: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        read_retry(|| self.session.get_part(message_id, part, mailbox.as_str()))
    }

    /// 高级搜索条件 → (全文关键词, 表单字段)。各字段只读实测过（2026-10-18）。
    pub fn search_fields(pattern: &str, filters: &SearchFilters) -> (String, Vec<(String, String)>) {
        let mut pattern = pattern.to_owned();
        let mut fields = Vec::new();
        for (value, name) in [(&filters.from, "from"), (&filters.to, "to"), (&filters.with, "dealings")] {
            if let Some(v) = value {
                fields.push((name.to_owned(), v.clone()));
            }
        }
        if !pattern.is_empty() && filters.subject_only {
            fields.push(("subject".to_owned(), std::mem::take(&mut pattern)));
        }
        if filters.since.is_some() || filters.until.is_some() {
            let since = filters.since.as_deref().unwrap_or("1970-01-01");
            let until = filters.until.as_ref().map(|u| format!("{u} 23:59:59")).unwrap_or_default();
            fields.push(("sentDate".to_owned(), format!("{since}:{until}")));
        }
        if let Some(f) = &filters.folder {
            fields.push(("fid".to_owned(), f.clone()));
        }
        if filters.attachment {
            fields.push(("attachType".to_owned(), "attached".to_owned()));
        }
        if filters.flagged {
            fields.push(("flagType".to_owned(), "flagged".to_owned()));
        }
        if filters.unread {
            fields.push(("read".to_owned(), "false".to_owned()));
        }
        (pattern, fields)
    }

    /// 服务器搜索。`snippet`：每行预览带正文前 100 字（实测）。
    pub fn search(
        &self,
        pattern: &str,
        offset: i64,
        limit: i64,
        filters: &SearchFilters,
        snippet: bool,
    ) -> AppResult<SearchResult> {
        if pattern.chars().count() > 1000 {
            return Err(ErrorCode::InvalidSearch.into());
        }
        let (pattern, fields) = Self::search_fields(pattern.trim(), filters);
        if pattern.is_empty() && fields.is_empty() {
            return Err(ErrorCode::InvalidSearch.into());
        }
        if offset < 0 || !(1..=100).contains(&limit) {
            return Err(ErrorCode::InvalidPage.into());
        }
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        if !pattern.is_empty() {
            form.append_pair("pattern", &pattern);
        }
        form.extend_pairs(&fields)
            .append_pair("start", &offset.to_string())
            .append_pair("limit", &limit.to_string())
            .append_pair("summaryWindowSize", if snippet { "100" } else { "0" });
        let body = form.finish().into_bytes();
        let response = read_retry(|| {
            self.session.post(
                "XT/jsp/mail.jsp",
                &[("func", "searchMessages")],
                "application/x-www-form-urlencoded",
                body.clone(),
            )
        })?;
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        let total = response.get("total").and_then(Value::as_i64).filter(|t| *t >= 0).ok_or_else(invalid)?;
        const DATE_KEYS: [&str; 3] = ["date", "receivedDate", "sentDate"];
        // 表单接口不带 tz 头：日期是账号时区（部署上是 Asia/Shanghai），换算成存储时区。
        let has_dates =
            rows.iter().any(|r| DATE_KEYS.iter().any(|k| r.get(*k).is_some_and(|v| !text(Some(v)).is_empty())));
        let zone = if has_dates { self.search_zone()? } else { None };
        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            let obj = row.as_object().ok_or_else(invalid)?;
            let id_ok = obj.get("id").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            let fid_ok = matches!(obj.get("fid"), Some(Value::String(_) | Value::Number(_)));
            let flags_ok = obj.get("flags").is_none_or(Value::is_object);
            if !(id_ok && fid_ok && flags_ok) {
                return Err(invalid());
            }
            let mut obj = obj.clone();
            if let Some(z) = zone {
                for k in DATE_KEYS {
                    if let Some(Value::String(s)) = obj.get(k)
                        && !s.is_empty()
                    {
                        let converted = mail_time::stored(s, z);
                        obj.insert(k.to_owned(), Value::String(converted));
                    }
                }
            }
            let fid = text(obj.get("fid"));
            messages.push(summary(&obj, &fid));
        }
        Ok(SearchResult { messages, total })
    }

    fn search_zone(&self) -> AppResult<Option<chrono::FixedOffset>> {
        match self.account_zone() {
            Ok(z) => Ok(Some(z)),
            Err(e) if e.code == ErrorCode::ScheduleZoneUnsupported => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 账号自己的 `time_zone` 属性（定时发送、自动回复日期按它读）。
    pub fn account_zone(&self) -> AppResult<chrono::FixedOffset> {
        if let Some(z) = *lock(&self.zone) {
            return Ok(z);
        }
        let response = self.read_call(Func::GetAttrs, &json!({"optionalAttrIds": ["time_zone"]}))?;
        let name = response.get("var").and_then(|v| v.get("time_zone")).and_then(Value::as_str).unwrap_or_default();
        let zone = mail_time::account_zone(name)?;
        *lock(&self.zone) = Some(zone);
        Ok(zone)
    }

    /// 本账号可用的发件地址（`getAllAccounts`）。
    pub fn account_identities(&self) -> AppResult<Vec<String>> {
        let response = read_retry(|| {
            self.session.post("XT/jsp/mail.jsp", &[("func", "getAllAccounts")], "text/x-json", b"{}".to_vec())
        })?;
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        let addrs = rows
            .iter()
            .map(|r| r.get("addr").and_then(Value::as_str).map(str::to_owned).ok_or_else(invalid))
            .collect::<AppResult<Vec<_>>>()?;
        address::normalize_recipients(&addrs)
    }

    fn update(
        &self,
        ids: &[String],
        attrs: Value,
        extra: Map<String, Value>,
        mailbox: &Mailbox,
    ) -> AppResult<Vec<String>> {
        let mut payload = json!({"ids": ids, "attrs": attrs, "returnOriginalMsgInfos": true});
        if let Some(map) = payload.as_object_mut() {
            map.extend(extra);
        }
        let response = self.write(Func::UpdateMessageInfos, &mailbox.extend(payload))?;
        confirmed(&response, ids)
    }

    fn checked_flags(flags: &Map<String, Value>) -> AppResult<()> {
        let ok = !flags.is_empty() && flags.iter().all(|(k, v)| (k == "read" || k == "flagged") && v.is_boolean());
        if ok { Ok(()) } else { Err(ErrorCode::InvalidMailAction.into()) }
    }

    /// 设置已读/星标；返回服务器确认的 id（批量接口 2026-10-17 实测）。
    pub fn set_flags(&self, ids: &[String], flags: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        Self::checked_flags(flags)?;
        let ids = unique_ids(ids)?;
        self.update(&ids, json!({"flags": flags}), Map::new(), mailbox)
    }

    /// 移动到同一邮箱内的已知文件夹；返回服务器确认的 id。
    pub fn move_messages(&self, ids: &[String], folder_id: &str, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        if folder_id.is_empty() || !self.has_folder(folder_id, mailbox)? {
            return Err(ErrorCode::InvalidMailAction.into());
        }
        let ids = unique_ids(ids)?;
        self.update(&ids, json!({"fid": fid_value(folder_id)}), Map::new(), mailbox)
    }

    /// 举报垃圾邮件（移到垃圾邮件）或不是垃圾邮件（移回收件箱）；移动本身带 reportType，服务器据此学习。
    pub fn report_spam(&self, ids: &[String], spam: bool) -> AppResult<Vec<String>> {
        let ids = unique_ids(ids)?;
        let target = if spam { SPAM } else { INBOX };
        let mut extra = Map::new();
        extra.insert("reportType".into(), Value::from(if spam { "spam" } else { "notspam" }));
        self.update(&ids, json!({"fid": fid_value(target)}), extra, &Mailbox::own())
    }

    /// 彻底删除（上层只允许在已删除和垃圾邮件里调用）。
    pub fn delete_messages(&self, ids: &[String], mailbox: &Mailbox) -> AppResult<Vec<String>> {
        let ids = unique_ids(ids)?;
        self.write(Func::DeleteMessages, &mailbox.extend(json!({"ids": ids})))?;
        Ok(ids)
    }

    /// 清空文件夹（彻底删除）。
    pub fn empty_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()> {
        self.write(Func::EmptyFolder, &mailbox.extend(json!({"id": numeric_fid(folder_id)?, "permanently": true})))?;
        Ok(())
    }

    /// 文件夹里全部未读邮件的 id（`filter {flags:{read:false}}`，总数与未读数一致，2026-10-19 实测）。
    pub fn unread_ids(&self, folder_id: &str, mailbox: &Mailbox, limit: usize) -> AppResult<Vec<String>> {
        let fid = numeric_fid(folder_id)?;
        let mut ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        while ids.len() < limit {
            let payload = mailbox.extend(json!({
                "fid": fid, "start": ids.len(), "limit": 100, "mode": "count", "order": "date", "desc": true,
                "returnTotal": true, "summaryWindowSize": 0, "filter": {"flags": {"read": false}},
            }));
            let response = self.read_call(Func::ListMessages, &payload)?;
            let rows = match response.get("var") {
                Some(Value::Object(v)) => v.get("messages"),
                other => other,
            }
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
            for id in rows.iter().filter_map(|r| r.get("id").and_then(Value::as_str)) {
                if seen.insert(id.to_owned()) {
                    ids.push(id.to_owned());
                }
            }
            if rows.len() < 100 {
                break;
            }
        }
        ids.truncate(limit);
        Ok(ids)
    }

    /// 新建文件夹（在 `parent` 下或顶层），返回新 id。服务器回执不总带 id，所以以前后列表对比为准。
    pub fn create_folder(&self, name: &str, parent: Option<&str>, mailbox: &Mailbox) -> AppResult<String> {
        let name = names::clean(name).ok_or_else(|| AppError::new(ErrorCode::InvalidFolderName))?;
        let parent_id = parent.map(numeric_fid).transpose()?.unwrap_or(0);
        let before: HashSet<String> = self.list_folders(mailbox)?.into_iter().map(|f| f.remote_id).collect();
        let response =
            self.write(Func::CreateFolders, &mailbox.extend(json!({"items": [{"name": name, "parent": parent_id}]})))?;
        lock(&self.folder_ids).remove(mailbox);
        let made: Vec<Folder> = self
            .list_folders(mailbox)?
            .into_iter()
            .filter(|f| !before.contains(&f.remote_id) && f.name == name)
            .collect();
        let reported: Vec<String> = match response.get("var") {
            Some(Value::Array(v)) => v.iter().map(|x| text(Some(x))).collect(),
            Some(v @ (Value::String(_) | Value::Number(_))) => vec![text(Some(v))],
            _ => Vec::new(),
        };
        made.iter()
            .find(|f| reported.contains(&f.remote_id))
            .or_else(|| if made.len() == 1 { made.first() } else { None })
            .map(|f| f.remote_id.clone())
            .ok_or_else(|| AppError::new(ErrorCode::MailUpdateUnconfirmed))
    }

    fn user_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<Folder> {
        let folder = self
            .list_folders(mailbox)?
            .into_iter()
            .find(|f| f.remote_id == folder_id)
            .ok_or_else(|| AppError::new(ErrorCode::InvalidFolder))?;
        if folder.system || folder.role.is_some() {
            return Err(ErrorCode::SystemFolder.into());
        }
        Ok(folder)
    }

    pub fn rename_folder(&self, folder_id: &str, name: &str, mailbox: &Mailbox) -> AppResult<()> {
        let folder = self.user_folder(folder_id, mailbox)?;
        let name = names::clean(name).ok_or_else(|| AppError::new(ErrorCode::InvalidFolderName))?;
        let items = json!([{"id": numeric_fid(&folder.remote_id)?, "name": name}]);
        self.write(Func::UpdateFolders, &mailbox.extend(json!({"items": items})))?;
        Ok(())
    }

    /// 删除空的用户文件夹。上层先把邮件移走，服务器从不连带删除邮件。
    pub fn delete_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()> {
        let folder = self.user_folder(folder_id, mailbox)?;
        // 数量未知也不删：服务器会连邮件一起删掉。
        if folder.counts.get("messageCount").and_then(Value::as_i64) != Some(0) {
            return Err(ErrorCode::FolderNotEmpty.into());
        }
        self.write(Func::DeleteFolders, &mailbox.extend(json!({"ids": [numeric_fid(&folder.remote_id)?]})))?;
        lock(&self.folder_ids).remove(mailbox);
        Ok(())
    }

    /// 白名单 `safelist` 和黑名单 `refuselist`（用户属性，逗号分隔；2026-10-19 只读实测）。
    pub fn sender_lists(&self) -> AppResult<SenderLists> {
        let response = self.read_call(Func::GetAttrs, &json!({"optionalAttrIds": ["safelist", "refuselist"]}))?;
        let var = response.get("var").and_then(Value::as_object).ok_or_else(invalid)?;
        let split = |k: &str| -> Vec<String> {
            var.get(k)
                .and_then(Value::as_str)
                .map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned).collect())
                .unwrap_or_default()
        };
        Ok(SenderLists { safelist: split("safelist"), refuselist: split("refuselist") })
    }

    pub fn set_sender_lists(&self, safelist: Option<&[String]>, refuselist: Option<&[String]>) -> AppResult<()> {
        let mut attrs = Map::new();
        if let Some(l) = safelist {
            attrs.insert("safelist".into(), Value::from(l.join(",")));
        }
        if let Some(l) = refuselist {
            attrs.insert("refuselist".into(), Value::from(l.join(",")));
        }
        if attrs.is_empty() {
            return Err(ErrorCode::InvalidSender.into());
        }
        self.write(Func::SetAttrs, &json!({"attrs": attrs}))?;
        Ok(())
    }

    /// 本账号可打开的共享/部门邮箱（`listSharedAccessMbox {showHidden, v:2}`；实测账号无共享邮箱，字段按 webmail）。
    pub fn shared_mailboxes(&self) -> AppResult<Vec<SharedMailbox>> {
        let response = self.read_call(Func::ListSharedMailboxes, &json!({"showHidden": true, "v": 2}))?;
        let rows = match response.get("var") {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::Array(rows)) => rows,
            Some(_) => return Err(invalid()),
        };
        Ok(rows
            .iter()
            .filter_map(|r| {
                let id = match r.get("id")? {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                let email = r.get("email")?.as_str().filter(|e| e.contains('@'))?.to_owned();
                Mailbox::parse(&format!("@{id}")).ok()?;
                Some(SharedMailbox {
                    id,
                    email,
                    name: text(r.get("remark")),
                    send: is_true_flag(r.get("send")),
                    rw: is_true_flag(r.get("rw")),
                    recallable: is_true_flag(r.get("recallable")),
                })
            })
            .collect())
    }

    /// 服务器明确拒绝时返回其 `FA_…` 代码（规则、标签等需要区分「重名」「上限」时用）。
    pub fn write_outcome(&self, func: Func, payload: &Value) -> AppResult<Outcome> {
        self.session.call_outcome(func, payload)
    }
}

/// 黑白名单。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct SenderLists {
    pub safelist: Vec<String>,
    pub refuselist: Vec<String>,
}

/// 原始邮件信头区的字段名（到第一个空行为止）。
fn header_names(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(256 * 1024)]);
    let mut names = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            continue;
        }
        if let Some((name, _)) = line.split_once(':') {
            names.push(name.trim().to_owned());
        }
    }
    names
}
