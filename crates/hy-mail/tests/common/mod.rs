//! 测试共用：恒等保护器、仓库内临时目录、内存假服务器。
#![allow(dead_code, clippy::field_reassign_with_default)]

use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::{Folder, FolderRole, MessagePage, MessageSummary};
use hy_core::search::SearchFilters;
use hy_crypto::CryptoService;
use hy_mail::{Mail, MailCache, MailServer};
use hy_protocol::client::{Mailbox, SearchResult, SenderLists, SharedMailbox};
use hy_protocol::delivery::InviteAnswer;
use hy_protocol::settings::{Tag, TagOp};
use hy_vault::{Protector, VaultResult};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub struct Identity;

impl Protector for Identity {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(plain.to_vec())
    }
    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mail-{name}-{}", std::process::id()));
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

#[derive(Default)]
pub struct Fake {
    pub offline: AtomicBool,
    pub folders: HashMap<String, Vec<Folder>>,
    pub pages: HashMap<String, Vec<MessageSummary>>,
    pub mime: HashMap<String, Vec<u8>>,
    pub too_large: Vec<String>,
    pub structure: Map<String, Value>,
    pub parts: HashMap<String, Vec<u8>>,
    pub shared: Mutex<Vec<SharedMailbox>>,
    pub downloads: AtomicUsize,
    pub calls: Mutex<Vec<String>>,
    pub unread: Vec<String>,
    pub refuse: Vec<String>,
    pub lists: Mutex<SenderLists>,
    pub found: Vec<MessageSummary>,
    pub certs: HashMap<String, String>,
    pub tags: Mutex<Vec<Tag>>,
    /// 移动调用超过这么多次后断网（0 = 不断）。
    pub moves_before_offline: usize,
    pub moves: AtomicUsize,
    /// 下一次调用报会话过期（一次）。
    pub expire: AtomicBool,
}

impl Fake {
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn check(&self, call: String) -> AppResult<()> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).push(call);
        if self.expire.swap(false, Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::SessionExpired));
        }
        if self.offline.load(Ordering::SeqCst) { Err(AppError::new(ErrorCode::NetworkError)) } else { Ok(()) }
    }
}

impl MailServer for Fake {
    fn list_folders(&self, mailbox: &Mailbox) -> AppResult<Vec<Folder>> {
        self.check(format!("folders{}", mailbox.as_str()))?;
        Ok(self.folders.get(mailbox.as_str()).cloned().unwrap_or_default())
    }
    fn list_messages(&self, folder_id: &str, _offset: i64, _limit: i64, mailbox: &Mailbox) -> AppResult<MessagePage> {
        self.check(format!("list {folder_id}{}", mailbox.as_str()))?;
        let items = self.pages.get(&format!("{folder_id}{}", mailbox.as_str())).cloned().unwrap_or_default();
        Ok(MessagePage { total: Some(items.len() as i64), items })
    }
    fn fetch_mime(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        self.check(format!("mime {message_id}{}", mailbox.as_str()))?;
        if self.too_large.iter().any(|m| m == message_id) {
            return Err(AppError::new(ErrorCode::ResponseTooLarge));
        }
        self.downloads.fetch_add(1, Ordering::SeqCst);
        self.mime.get(message_id).cloned().ok_or_else(|| AppError::new(ErrorCode::Internal))
    }
    fn read_structure(&self, message_id: &str, _mailbox: &Mailbox) -> AppResult<Map<String, Value>> {
        self.check(format!("structure {message_id}"))?;
        Ok(self.structure.clone())
    }
    fn fetch_part(&self, message_id: &str, part: &str, _mailbox: &Mailbox) -> AppResult<Vec<u8>> {
        self.check(format!("part {message_id}/{part}"))?;
        self.parts.get(part).cloned().ok_or_else(|| AppError::new(ErrorCode::Internal))
    }
    fn shared_mailboxes(&self) -> AppResult<Vec<SharedMailbox>> {
        self.check("shared".into())?;
        Ok(self.shared.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn set_flags(&self, ids: &[String], flags: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.check(format!("flags {} {}{}", ids.join(","), Value::Object(flags.clone()), mailbox.as_str()))?;
        Ok(self.confirm(ids))
    }
    fn public_certificates(&self, emails: &[String]) -> AppResult<std::collections::BTreeMap<String, String>> {
        self.check(format!("certs {}", emails.join(",")))?;
        Ok(self.certs.iter().filter(|(k, _)| emails.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect())
    }
    fn list_tags(&self) -> AppResult<Vec<Tag>> {
        self.check("tags".into())?;
        Ok(self.tags.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn manage_tags(&self, op: TagOp, payload: &[Value]) -> AppResult<()> {
        self.check(format!("managetags {op:?}"))?;
        let mut tags = self.tags.lock().unwrap_or_else(|e| e.into_inner());
        for item in payload {
            match op {
                TagOp::Delete => tags.retain(|t| Some(t.id.as_str()) != item.as_str()),
                _ => {
                    let id = item[0].as_str().unwrap_or_default().to_owned();
                    let name = item[1]["name"].as_str().unwrap_or_default().to_owned();
                    let color = item[1]["color"].as_str().unwrap_or_default().to_owned();
                    tags.retain(|t| t.id != id);
                    tags.push(Tag { id, name, color, named: true });
                }
            }
        }
        Ok(())
    }
    fn update_message_tags(&self, ids: &[String], add: &[String], remove: &[String]) -> AppResult<Vec<String>> {
        self.check(format!("tagmail {} +{} -{}", ids.join(","), add.join(","), remove.join(",")))?;
        Ok(ids.to_vec())
    }
    fn tagged_messages(&self, tag_id: &str, _offset: i64, _limit: i64) -> AppResult<MessagePage> {
        self.check(format!("tagged {tag_id}"))?;
        Ok(MessagePage { total: Some(self.found.len() as i64), items: self.found.clone() })
    }
    fn respond_invitation(&self, message_id: &str, answer: InviteAnswer) -> AppResult<()> {
        self.check(format!("respond {message_id} {answer:?}"))
    }
    fn move_messages(&self, ids: &[String], folder_id: &str, mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.check(format!("move {} {folder_id}{}", ids.join(","), mailbox.as_str()))?;
        let n = self.moves.fetch_add(1, Ordering::SeqCst) + 1;
        if self.moves_before_offline > 0 && n > self.moves_before_offline {
            return Err(AppError::new(ErrorCode::NetworkError));
        }
        Ok(self.confirm(ids))
    }
    fn report_spam(&self, ids: &[String], spam: bool) -> AppResult<Vec<String>> {
        self.check(format!("spam {} {spam}", ids.join(",")))?;
        Ok(self.confirm(ids))
    }
    fn delete_messages(&self, ids: &[String], _mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.check(format!("delete {}", ids.join(",")))?;
        Ok(self.confirm(ids))
    }
    fn empty_folder(&self, folder_id: &str, _mailbox: &Mailbox) -> AppResult<()> {
        self.check(format!("empty {folder_id}"))
    }
    fn unread_ids(&self, folder_id: &str, _mailbox: &Mailbox, _limit: usize) -> AppResult<Vec<String>> {
        self.check(format!("unread {folder_id}"))?;
        Ok(self.unread.clone())
    }
    fn create_folder(&self, name: &str, parent: Option<&str>, _mailbox: &Mailbox) -> AppResult<String> {
        self.check(format!("create {name} {parent:?}"))?;
        Ok("200".into())
    }
    fn rename_folder(&self, folder_id: &str, name: &str, _mailbox: &Mailbox) -> AppResult<()> {
        self.check(format!("rename {folder_id} {name}"))
    }
    fn delete_folder(&self, folder_id: &str, _mailbox: &Mailbox) -> AppResult<()> {
        self.check(format!("rmdir {folder_id}"))
    }
    fn sender_lists(&self) -> AppResult<SenderLists> {
        self.check("lists".into())?;
        Ok(self.lists.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn set_sender_lists(&self, safelist: Option<&[String]>, refuselist: Option<&[String]>) -> AppResult<()> {
        self.check(format!("setlists {safelist:?} {refuselist:?}"))?;
        let mut lists = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = safelist {
            lists.safelist = l.to_vec();
        }
        if let Some(l) = refuselist {
            lists.refuselist = l.to_vec();
        }
        Ok(())
    }
    fn search(&self, pattern: &str, _offset: i64, _limit: i64, filters: &SearchFilters) -> AppResult<SearchResult> {
        self.check(format!("search {pattern} subject={}", filters.subject_only))?;
        Ok(SearchResult { total: self.found.len() as i64, messages: self.found.clone() })
    }
}

impl Fake {
    /// 服务器确认的 id：`refuse` 里的不确认。
    fn confirm(&self, ids: &[String]) -> Vec<String> {
        ids.iter().filter(|i| !self.refuse.contains(i)).cloned().collect()
    }
}

pub fn folder(id: &str, name: &str, role: Option<FolderRole>, unread: i64) -> Folder {
    let counts = json!({"messageCount": 10, "unreadMessageCount": unread});
    Folder {
        remote_id: id.into(),
        name: name.into(),
        role,
        counts: counts.as_object().cloned().unwrap_or_default(),
        parent: None,
        system: role.is_some(),
    }
}

pub fn summary(id: &str, fid: &str, size: Option<i64>) -> MessageSummary {
    MessageSummary {
        remote_id: id.into(),
        folder_id: fid.into(),
        subject: format!("subject {id}"),
        sender: "li@example.invalid".into(),
        date_text: "2026-12-02 10:00:00".into(),
        flags: Map::new(),
        preview: String::new(),
        recipients: String::new(),
        size,
        schedule_at: None,
        tags: Vec::new(),
    }
}

pub fn mail(scratch: &Scratch, fake: Fake) -> (Mail, Arc<Fake>, Arc<CryptoService>) {
    let fake = Arc::new(fake);
    let cache = Arc::new(MailCache::open(&scratch.0.join("c.db"), &Identity).unwrap_or_else(|e| panic!("{e:?}")));
    let crypto = Arc::new(CryptoService::new());
    (Mail::new(fake.clone(), cache, crypto.clone()), fake, crypto)
}

pub fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}
