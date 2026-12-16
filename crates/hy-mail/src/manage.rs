//! 邮件操作：标记、移动、删除、举报垃圾、彻底删除、文件夹管理、黑白名单。
//!
//! 每个操作接受一批 id，整批发给服务器；服务器没确认的逐封重试，部分失败不会被忽略。
//! 共享邮箱的邮件只在有写权限时可改，且不能移出它所在的邮箱。

use crate::folders::{self, FolderView, SharedView};
use crate::read::{Mail, lock, stored};
use hy_core::address;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::FolderRole;
use hy_protocol::client::{Mailbox, SenderLists};
use serde::Serialize;
use serde_json::{Map, Value};

/// 服务器文件夹最多嵌套的层数（index.jsp maxFolderNestLevel）。
pub const MAX_FOLDER_DEPTH: usize = 5;
/// 黑/白名单各自的上限。
pub const SENDER_LIST_LIMIT: usize = 500;
const BATCH: usize = 100;

/// 批量操作的结果和操作后的计数。
#[derive(Clone, Debug, Default, Serialize)]
pub struct Outcome {
    pub done: Vec<String>,
    pub failed: Vec<String>,
    /// 删除时已在已删除里、没有移动的。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    pub folders: Vec<FolderView>,
    pub shared: Vec<SharedView>,
}

/// 黑白名单哪一个。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SenderList {
    Safe,
    Refuse,
}

impl SenderList {
    pub fn parse(s: &str) -> AppResult<Self> {
        match s {
            "safelist" => Ok(Self::Safe),
            "refuselist" => Ok(Self::Refuse),
            _ => Err(ErrorCode::InvalidSender.into()),
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Safe => Self::Refuse,
            Self::Refuse => Self::Safe,
        }
    }

    fn of(self, lists: &SenderLists) -> &Vec<String> {
        match self {
            Self::Safe => &lists.safelist,
            Self::Refuse => &lists.refuselist,
        }
    }

    fn of_mut(self, lists: &mut SenderLists) -> &mut Vec<String> {
        match self {
            Self::Safe => &mut lists.safelist,
            Self::Refuse => &mut lists.refuselist,
        }
    }
}

/// 本人的地址和公司域名：不能把自己拉黑。
#[derive(Clone, Debug, Default)]
pub struct Own<'a> {
    pub addresses: &'a [String],
    pub internal_domains: &'a [String],
}

/// 这些错误时不再逐封重试（每封都会一样失败）。
fn stops(code: ErrorCode) -> bool {
    crate::read::OFFLINE.contains(&code) || matches!(code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated)
}

/// 去掉重复 id，保持顺序（重复的会让计数多减）。
fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

impl Mail {
    /// 一批 id 都属于同一个邮箱：返回 (服务器 id, 邮箱参数, 邮箱)。共享邮箱要求写权限。
    fn same_mailbox(&self, ids: &[String]) -> AppResult<(Vec<String>, Mailbox, Option<String>)> {
        let located: Vec<(String, Option<String>)> = ids.iter().map(|m| self.locate(m)).collect();
        let mailbox = located.first().and_then(|(_, b)| b.clone());
        if located.iter().any(|(_, b)| *b != mailbox) {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        if let Some(b) = &mailbox {
            let writable = lock(&self.shared).iter().any(|s| &s.id == b && s.rw);
            if !writable {
                return Err(ErrorCode::SharedReadOnly.into());
            }
        }
        let arg = folders::mailbox_arg(mailbox.as_deref())?;
        Ok((located.into_iter().map(|(r, _)| r).collect(), arg, mailbox))
    }

    /// 整批发一次；没确认的逐封重试。只有一封时失败直接报错；全部失败报最后一个错。
    fn apply(
        &self,
        remote: &[String],
        call: impl Fn(&[String]) -> AppResult<Vec<String>>,
    ) -> AppResult<(Vec<usize>, Vec<usize>)> {
        let index = |ids: &[String]| -> Vec<usize> {
            remote.iter().enumerate().filter(|(_, id)| ids.contains(id)).map(|(i, _)| i).collect()
        };
        let mut confirmed: Vec<String> = Vec::new();
        if remote.len() > 1 {
            // 服务器一次最多 100 封。前面的批已生效、后面的批失败时，返回部分结果让调用方记账，不能丢掉。
            for chunk in remote.chunks(BATCH) {
                match call(chunk) {
                    Ok(ids) => confirmed.extend(ids),
                    Err(e) if e.code == ErrorCode::MailUpdateUnconfirmed => {}
                    Err(e) if confirmed.is_empty() => return Err(e),
                    Err(_) => {
                        let done = index(&confirmed);
                        let failed = (0..remote.len()).filter(|i| !done.contains(i)).collect();
                        return Ok((done, failed));
                    }
                }
            }
        }
        let (mut done, mut failed, mut last) = (Vec::new(), Vec::new(), None);
        for (i, id) in remote.iter().enumerate() {
            if confirmed.contains(id) {
                done.push(i);
                continue;
            }
            if last.as_ref().is_some_and(|e: &AppError| stops(e.code)) {
                failed.push(i); // 断网或登录失效：剩下的不再逐封重试。
                continue;
            }
            match call(std::slice::from_ref(id)) {
                Ok(ids) if ids.contains(id) => done.push(i),
                Ok(_) => {
                    failed.push(i);
                    last = Some(AppError::new(ErrorCode::MailUpdateUnconfirmed));
                }
                Err(e) if remote.len() == 1 => return Err(e),
                Err(e) => {
                    failed.push(i);
                    last = Some(e);
                }
            }
        }
        match last {
            Some(e) if done.is_empty() => Err(e),
            _ => Ok((done, failed)),
        }
    }

    fn adjust(&self, fid: &str, unread: i64, total: i64) {
        let bump = |f: &mut FolderView| {
            f.unread = (f.unread + unread).max(0);
            if let Some(t) = f.total.as_mut() {
                *t = (*t + total).max(0);
            }
        };
        if let Some(f) = lock(&self.folders).iter_mut().find(|f| f.id == fid) {
            bump(f);
            return;
        }
        let mut shared = lock(&self.shared);
        for b in shared.iter_mut() {
            if let Some(f) = b.folders.iter_mut().find(|f| f.id == fid) {
                bump(f);
                b.recount();
            }
        }
    }

    fn save_counts(&self) -> AppResult<()> {
        let folders = lock(&self.folders).clone();
        if !folders.is_empty() {
            self.cache.set("folders", &folders).map_err(stored)?;
        }
        let shared = lock(&self.shared).clone();
        if !shared.is_empty() {
            self.cache.set("shared", &shared).map_err(stored)?;
        }
        Ok(())
    }

    fn outcome(&self, done: Vec<String>, failed: Vec<String>) -> Outcome {
        Outcome {
            done,
            failed,
            skipped: Vec::new(),
            folders: lock(&self.folders).clone(),
            shared: lock(&self.shared).clone(),
        }
    }

    fn split(ids: &[String], (done, failed): (Vec<usize>, Vec<usize>)) -> (Vec<String>, Vec<String>) {
        (done.into_iter().map(|i| ids[i].clone()).collect(), failed.into_iter().map(|i| ids[i].clone()).collect())
    }

    /// 标已读/未读、加/去旗标。
    pub fn set_flags(&self, ids: &[String], read: Option<bool>, flagged: Option<bool>) -> AppResult<Outcome> {
        let ids = &unique(ids);
        let mut flags = Map::new();
        for (k, v) in [("read", read), ("flagged", flagged)] {
            if let Some(v) = v {
                flags.insert(k.into(), Value::Bool(v));
            }
        }
        if ids.is_empty() || flags.is_empty() {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        let (remote, mailbox, _) = self.same_mailbox(ids)?;
        let result = self.apply(&remote, |batch| self.server.set_flags(batch, &flags, &mailbox))?;
        let (done, failed) = Self::split(ids, result);
        for m in &done {
            let before = self.cache.summary(m);
            if let (Some(row), Some(read)) = (&before, read)
                && row.flag("read") != read
            {
                self.adjust(&row.fid, if read { -1 } else { 1 }, 0);
            }
            self.cache
                .modify(m, |r| {
                    for (k, v) in &flags {
                        r.flags.insert(k.clone(), v.as_bool().unwrap_or(false));
                    }
                })
                .map_err(stored)?;
        }
        self.save_counts()?;
        Ok(self.outcome(done, failed))
    }

    /// 移到另一个文件夹（同一邮箱内）。
    pub fn move_to(&self, ids: &[String], folder_id: &str) -> AppResult<Outcome> {
        let ids = &unique(ids);
        if ids.is_empty() {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        let (remote, mailbox, owner) = self.same_mailbox(ids)?;
        let (target, target_box) = self.locate(folder_id);
        if target_box != owner {
            return Err(ErrorCode::SharedMoveOutside.into());
        }
        let result = self.apply(&remote, |batch| self.server.move_messages(batch, &target, &mailbox))?;
        let (done, failed) = Self::split(ids, result);
        for m in &done {
            self.moved(m, folder_id)?;
        }
        self.save_counts()?;
        Ok(self.outcome(done, failed))
    }

    /// 一封邮件已移到 `folder_id`：计数和缓存跟着改。
    fn moved(&self, mid: &str, folder_id: &str) -> AppResult<()> {
        if let Some(row) = self.cache.summary(mid)
            && !row.fid.is_empty()
            && row.fid != folder_id
        {
            let unread = i64::from(!row.flag("read"));
            self.adjust(&row.fid, -unread, -1);
            self.adjust(folder_id, unread, 1);
        }
        self.cache.modify(mid, |r| r.fid = folder_id.to_owned()).map_err(stored)
    }

    fn role_id(&self, role: FolderRole, mailbox: Option<&str>, default: &str) -> String {
        let found = match mailbox {
            None => lock(&self.folders).iter().find(|f| f.role == Some(role)).map(|f| f.id.clone()),
            Some(b) => lock(&self.shared)
                .iter()
                .find(|s| s.id == b)
                .and_then(|s| s.folders.iter().find(|f| f.role == Some(role)).map(|f| f.id.clone())),
        };
        found.unwrap_or_else(|| mailbox.map_or_else(|| default.to_owned(), |b| format!("{default}@{b}")))
    }

    /// 删除 = 移到已删除；已经在已删除里的不动（彻底删除是 `purge`）。
    pub fn delete(&self, ids: &[String]) -> AppResult<Outcome> {
        let mailbox = ids.first().and_then(|m| self.locate(m).1);
        let trash = self.role_id(FolderRole::Trash, mailbox.as_deref(), "4");
        let (movable, skipped): (Vec<String>, Vec<String>) =
            ids.iter().cloned().partition(|m| self.cache.summary(m).is_none_or(|r| r.fid != trash));
        if movable.is_empty() {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        let mut outcome = self.move_to(&movable, &trash)?;
        outcome.skipped = skipped;
        Ok(outcome)
    }

    /// 举报垃圾邮件（移到垃圾邮件）或“这不是垃圾邮件”（回收件箱）。只限本人邮箱。
    /// `block` 时把发件人加入黑名单（垃圾）或白名单（不是垃圾）；名单这一步失败不影响已移动的邮件。
    pub fn report_spam(&self, ids: &[String], spam: bool, block: bool, own: &Own<'_>) -> AppResult<SpamOutcome> {
        let ids = &unique(ids);
        if ids.is_empty() || ids.iter().any(|m| self.locate(m).1.is_some()) {
            return Err(ErrorCode::SpamNotAllowed.into());
        }
        let target =
            if spam { self.role_id(FolderRole::Spam, None, "5") } else { self.role_id(FolderRole::Inbox, None, "1") };
        let before: Vec<Option<crate::Row>> = ids.iter().map(|m| self.cache.summary(m)).collect();
        let (done, failed) = Self::split(ids, self.apply(ids, |batch| self.server.report_spam(batch, spam))?);
        for m in &done {
            self.moved(m, &target)?;
        }
        self.save_counts()?;
        let mut senders: Vec<String> = ids
            .iter()
            .zip(&before)
            .filter(|(m, _)| done.contains(m))
            .filter_map(|(_, r)| r.as_ref().map(|r| r.from_email.to_lowercase()))
            .filter(|e| !e.is_empty())
            .collect();
        senders.sort();
        senders.dedup();
        let mut result = SpamOutcome { outcome: self.outcome(done, failed), lists: None, list_error: None };
        if block && !senders.is_empty() {
            let kind = if spam { SenderList::Refuse } else { SenderList::Safe };
            match self.add_senders(kind, &senders, own) {
                Ok(lists) => result.lists = Some(lists),
                Err(e) if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) => return Err(e),
                Err(e) => result.list_error = Some(e.code.as_str()),
            }
        }
        Ok(result)
    }

    fn purgeable(&self) -> Vec<String> {
        lock(&self.folders)
            .iter()
            .filter(|f| matches!(f.role, Some(FolderRole::Trash | FolderRole::Spam)))
            .map(|f| f.id.clone())
            .collect()
    }

    /// 彻底删除：只限本人邮箱里已删除和垃圾邮件中的邮件（页面每次两次确认）。
    pub fn purge(&self, ids: &[String]) -> AppResult<Outcome> {
        let ids = &unique(ids);
        let allowed = self.purgeable();
        let before: Vec<Option<crate::Row>> = ids.iter().map(|m| self.cache.summary(m)).collect();
        let refused = ids.is_empty()
            || ids
                .iter()
                .zip(&before)
                .any(|(m, r)| self.locate(m).1.is_some() || r.as_ref().is_none_or(|r| !allowed.contains(&r.fid)));
        if refused {
            return Err(ErrorCode::PurgeNotAllowed.into());
        }
        // 每批删完立刻更新本地：后面的批失败时，已删掉的不会还留在缓存里。
        let mut done: Vec<String> = Vec::new();
        let mut error = None;
        for (chunk, rows) in ids.chunks(BATCH).zip(before.chunks(BATCH)) {
            let confirmed = match self.server.delete_messages(chunk, &Mailbox::own()) {
                Ok(c) => c,
                Err(e) => {
                    error = Some(e);
                    break;
                }
            };
            for (m, row) in chunk.iter().zip(rows) {
                if !confirmed.contains(m) {
                    continue;
                }
                if let Some(row) = row {
                    self.adjust(&row.fid, -i64::from(!row.flag("read")), -1);
                }
                self.cache.purge(m).map_err(stored)?;
                self.forget_document(m);
                done.push(m.clone());
            }
        }
        self.save_counts()?;
        match error {
            Some(e) if done.is_empty() => Err(e),
            _ if done.is_empty() => Err(ErrorCode::MailUpdateUnconfirmed.into()),
            _ => {
                let failed = ids.iter().filter(|m| !done.contains(m)).cloned().collect();
                Ok(self.outcome(done, failed))
            }
        }
    }

    /// 清空已删除或垃圾邮件（全部彻底删除）。返回删掉的封数（服务器计数）。
    pub fn empty_folder(&self, folder_id: &str) -> AppResult<i64> {
        let folder = self.own_folder(folder_id)?;
        if !self.purgeable().contains(&folder.id) {
            return Err(ErrorCode::PurgeNotAllowed.into());
        }
        self.server.empty_folder(&folder.id, &Mailbox::own())?;
        for mid in self.cache.known_ids(&folder.id) {
            self.cache.purge(&mid).map_err(stored)?;
            self.forget_document(&mid);
        }
        self.folders(true)?;
        Ok(folder.total.unwrap_or(0))
    }

    /// 一个文件夹的全部未读标为已读（服务器列出未读 id，每 100 封一批）。返回标了哪些，页面可以撤销。
    pub fn mark_all_read(&self, folder_id: &str) -> AppResult<Outcome> {
        let (fid, mailbox) = self.locate(folder_id);
        if let Some(b) = &mailbox
            && !lock(&self.shared).iter().any(|s| &s.id == b && s.rw)
        {
            return Err(ErrorCode::SharedReadOnly.into());
        }
        let known = lock(&self.folders).iter().any(|f| f.id == folder_id)
            || lock(&self.shared).iter().any(|s| s.folders.iter().any(|f| f.id == folder_id));
        if !known {
            return Err(ErrorCode::InvalidFolder.into());
        }
        let unread = self.server.unread_ids(&fid, &folders::mailbox_arg(mailbox.as_deref())?, usize::MAX)?;
        let ids: Vec<String> =
            unread.into_iter().map(|m| mailbox.as_ref().map_or_else(|| m.clone(), |b| format!("{m}@{b}"))).collect();
        let (mut done, mut failed) = (Vec::new(), Vec::new());
        for (i, chunk) in ids.chunks(BATCH).enumerate() {
            match self.set_flags(chunk, Some(true), None) {
                Ok(r) => {
                    done.extend(r.done);
                    failed.extend(r.failed);
                }
                Err(e) if done.is_empty() => return Err(e),
                Err(_) => {
                    failed.extend(ids.iter().skip(i * BATCH).cloned());
                    break;
                }
            }
        }
        if mailbox.is_some() {
            self.shared_mailboxes(true)?;
        } else {
            self.folders(true)?;
        }
        Ok(self.outcome(done, failed))
    }

    // ------------------------------------------------------------ 文件夹管理（只限本人邮箱）

    fn own_folder(&self, folder_id: &str) -> AppResult<FolderView> {
        if self.locate(folder_id).1.is_some() {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        self.folders(true)?.into_iter().find(|f| f.id == folder_id).ok_or_else(|| ErrorCode::InvalidFolder.into())
    }

    fn user_folder(&self, folder_id: &str) -> AppResult<FolderView> {
        let folder = self.own_folder(folder_id)?;
        if folder.system || folder.role.is_some() {
            return Err(ErrorCode::SystemFolder.into());
        }
        Ok(folder)
    }

    fn check_name(&self, name: &str, parent: Option<&str>, skip: Option<&str>) -> AppResult<String> {
        let name = hy_core::names::clean(name).ok_or_else(|| AppError::new(ErrorCode::InvalidFolderName))?;
        let lower = name.to_lowercase();
        let taken = lock(&self.folders)
            .iter()
            .any(|f| f.name.to_lowercase() == lower && f.parent.as_deref() == parent && Some(f.id.as_str()) != skip);
        if taken { Err(ErrorCode::FolderExists.into()) } else { Ok(name) }
    }

    /// 新建顶层文件夹或本人文件夹的子文件夹。返回新 id。
    pub fn create_folder(&self, name: &str, parent: Option<&str>) -> AppResult<String> {
        self.folders(true)?;
        if let Some(p) = parent {
            // depth 从 0 计，新文件夹在第 depth + 2 层。
            if self.user_folder(p)?.depth + 2 > MAX_FOLDER_DEPTH {
                return Err(ErrorCode::FolderDepthLimit.into());
            }
        }
        let name = self.check_name(name, parent, None)?;
        let id = self.server.create_folder(&name, parent, &Mailbox::own())?;
        self.folders(true)?;
        Ok(id)
    }

    pub fn rename_folder(&self, folder_id: &str, name: &str) -> AppResult<()> {
        let folder = self.user_folder(folder_id)?;
        let name = self.check_name(name, folder.parent.as_deref(), Some(&folder.id))?;
        if name != folder.name {
            self.server.rename_folder(&folder.id, &name, &Mailbox::own())?;
        }
        self.folders(true)?;
        Ok(())
    }

    /// 删除本人文件夹。里面的邮件先移到已删除（`to_inbox` 时回收件箱），绝不随文件夹删掉；
    /// 有子文件夹时先删子文件夹；有邮件没移走就保留文件夹。返回移动的封数。
    pub fn delete_folder(&self, folder_id: &str, empty_to: Option<FolderRole>) -> AppResult<usize> {
        let folder = self.user_folder(folder_id)?;
        if lock(&self.folders).iter().any(|f| f.parent.as_deref() == Some(folder.id.as_str())) {
            return Err(ErrorCode::FolderHasChildren.into());
        }
        let mut moved = 0;
        if self.has_mail(&folder)? {
            let target = match empty_to {
                Some(FolderRole::Trash) => self.role_id(FolderRole::Trash, None, "4"),
                Some(FolderRole::Inbox) => self.role_id(FolderRole::Inbox, None, "1"),
                _ => return Err(ErrorCode::FolderNotEmpty.into()),
            };
            let ids = self.folder_ids(&folder.id, folder.total.unwrap_or(100_000))?;
            for chunk in ids.chunks(BATCH) {
                moved += self.move_to(chunk, &target)?.done.len();
            }
            if self.has_mail(&self.user_folder(&folder.id)?)? {
                return Err(ErrorCode::FolderNotEmpty.into());
            }
        }
        self.server.delete_folder(&folder.id, &Mailbox::own())?;
        for mid in self.cache.known_ids(&folder.id) {
            self.cache.remove(&mid).map_err(stored)?;
        }
        self.folders(true)?;
        Ok(moved)
    }

    /// 文件夹里还有没有邮件。服务器没报数量时去列一封看看，绝不当作空的。
    fn has_mail(&self, folder: &FolderView) -> AppResult<bool> {
        match folder.total {
            Some(n) => Ok(n > 0),
            None => Ok(!self.server.list_messages(&folder.id, 0, 1, &Mailbox::own())?.items.is_empty()),
        }
    }

    fn folder_ids(&self, folder_id: &str, total: i64) -> AppResult<Vec<String>> {
        let mut ids: Vec<String> = Vec::new();
        let mut offset = 0;
        while offset < total + 100 {
            let page = self.server.list_messages(folder_id, offset, 100, &Mailbox::own())?;
            for item in &page.items {
                if !ids.contains(&item.remote_id) {
                    ids.push(item.remote_id.clone());
                }
            }
            if page.items.len() < 100 {
                break;
            }
            offset += 100;
        }
        Ok(ids)
    }

    // ------------------------------------------------------------ 黑白名单

    pub fn sender_lists(&self) -> AppResult<SenderLists> {
        self.server.sender_lists()
    }

    fn sender_entry(kind: SenderList, value: &str, own: &Own<'_>) -> AppResult<String> {
        let mut value = value.trim().to_lowercase();
        if value.starts_with('@') {
            value.insert(0, '*');
        }
        if value.len() > 254 || !address::is_sender_pattern(&value) {
            return Err(ErrorCode::InvalidSender.into());
        }
        let own_domains = own.addresses.iter().filter_map(|a| address::domain(a.trim()));
        let mut domains: Vec<String> =
            own.internal_domains.iter().map(|d| d.trim().to_lowercase()).chain(own_domains).collect();
        domains.iter_mut().for_each(|d| *d = d.to_lowercase());
        let is_self = own.addresses.iter().any(|a| a.trim().to_lowercase() == value)
            || value.strip_prefix("*@").is_some_and(|d| domains.iter().any(|i| i == d));
        if kind == SenderList::Refuse && is_self {
            return Err(ErrorCode::SenderIsSelf.into());
        }
        Ok(value)
    }

    /// 把地址（或 `*@域名`）加到一个名单；在另一个名单上的会移过来。
    pub fn add_senders(&self, kind: SenderList, values: &[String], own: &Own<'_>) -> AppResult<SenderLists> {
        let mut entries: Vec<String> = Vec::new();
        for v in values {
            let e = Self::sender_entry(kind, v, own)?;
            if !entries.contains(&e) {
                entries.push(e);
            }
        }
        let lists = self.server.sender_lists()?;
        let mut changed = lists.clone();
        let listed = |list: &[String], e: &str| list.iter().any(|x| x.to_lowercase() == e);
        kind.of_mut(&mut changed).extend(entries.iter().filter(|e| !listed(kind.of(&lists), e)).cloned());
        let other_changed = entries.iter().any(|e| listed(kind.other().of(&lists), e));
        if other_changed {
            kind.other().of_mut(&mut changed).retain(|x| !entries.contains(&x.to_lowercase()));
        }
        if kind.of(&changed).len() > SENDER_LIST_LIMIT {
            return Err(ErrorCode::SenderListLimit.into());
        }
        if kind.of(&changed) != kind.of(&lists) || other_changed {
            let pick = |k: SenderList| (k == kind || other_changed).then(|| k.of(&changed).as_slice());
            self.server.set_sender_lists(pick(SenderList::Safe), pick(SenderList::Refuse))?;
        }
        Ok(changed)
    }

    pub fn remove_sender(&self, kind: SenderList, value: &str) -> AppResult<SenderLists> {
        let mut lists = self.server.sender_lists()?;
        let value = value.trim().to_lowercase();
        let before = kind.of(&lists).len();
        kind.of_mut(&mut lists).retain(|e| e.to_lowercase() != value);
        if kind.of(&lists).len() != before {
            let list = Some(kind.of(&lists).as_slice());
            match kind {
                SenderList::Safe => self.server.set_sender_lists(list, None)?,
                SenderList::Refuse => self.server.set_sender_lists(None, list)?,
            }
        }
        Ok(lists)
    }
}

/// 举报垃圾的结果；`list_error` 是名单那一步的错误码（邮件已经移动）。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpamOutcome {
    #[serde(flatten)]
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lists: Option<SenderLists>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_error: Option<&'static str>,
}
