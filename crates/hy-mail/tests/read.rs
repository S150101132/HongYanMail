#![allow(clippy::field_reassign_with_default)] // 假服务器按测试逐项填写，更好读。
//! 列表与读信用例，用内存里的假服务器。

use hy_core::consent::EncryptionState;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::{Folder, FolderRole, MessagePage, MessageSummary};
use hy_crypto::CryptoService;
use hy_mail::{MailCache, MailServer, Reader};
use hy_protocol::client::{Mailbox, SharedMailbox};
use hy_vault::{Protector, VaultResult};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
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
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("read-{name}-{}", std::process::id()));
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
struct Fake {
    offline: AtomicBool,
    folders: HashMap<String, Vec<Folder>>,
    pages: HashMap<String, Vec<MessageSummary>>,
    mime: HashMap<String, Vec<u8>>,
    too_large: Vec<String>,
    structure: Map<String, Value>,
    parts: HashMap<String, Vec<u8>>,
    shared: Vec<SharedMailbox>,
    downloads: AtomicUsize,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn check(&self, call: String) -> AppResult<()> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).push(call);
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
        Ok(self.shared.clone())
    }
    fn set_flags(&self, ids: &[String], _flags: &Map<String, Value>, _mailbox: &Mailbox) -> AppResult<Vec<String>> {
        self.check("flags".into())?;
        Ok(ids.to_vec())
    }
}

fn folder(id: &str, name: &str, role: Option<FolderRole>, unread: i64) -> Folder {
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

fn summary(id: &str, fid: &str, size: Option<i64>) -> MessageSummary {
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

fn reader(scratch: &Scratch, fake: Fake) -> (Reader, Arc<Fake>, Arc<CryptoService>) {
    let fake = Arc::new(fake);
    let cache = Arc::new(MailCache::open(&scratch.0.join("c.db"), &Identity).unwrap_or_else(|e| panic!("{e:?}")));
    let crypto = Arc::new(CryptoService::new());
    (Reader::new(fake.clone(), cache, crypto.clone()), fake, crypto)
}

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

#[test]
fn folders_fall_back_to_the_cache_offline() {
    let scratch = Scratch::new("folders");
    let mut fake = Fake::default();
    fake.folders.insert(
        String::new(),
        vec![folder("3", "已发送", Some(FolderRole::Sent), 0), folder("1", "收件箱", Some(FolderRole::Inbox), 2)],
    );
    let (reader, fake, _) = reader(&scratch, fake);
    fake.offline.store(true, Ordering::SeqCst);
    assert_eq!(reader.folders(true).err().map(|e| e.code), Some(ErrorCode::NetworkError), "nothing cached yet");
    fake.offline.store(false, Ordering::SeqCst);
    let online = ok(reader.folders(true));
    assert_eq!(online.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["1", "3"]);
    fake.offline.store(true, Ordering::SeqCst);
    assert_eq!(ok(reader.folders(true)), online);
}

#[test]
fn shared_mailbox_mail_lives_under_qualified_ids() {
    let scratch = Scratch::new("shared");
    let mut fake = Fake::default();
    fake.shared = vec![SharedMailbox {
        id: "ops".into(),
        email: "ops@example.invalid".into(),
        name: "Ops".into(),
        send: true,
        rw: false,
        recallable: false,
    }];
    fake.folders.insert(
        "@ops".into(),
        vec![folder("1", "收件箱", Some(FolderRole::Inbox), 4), folder("3", "已发送", Some(FolderRole::Sent), 9)],
    );
    fake.pages.insert("1@ops".into(), vec![summary("77", "1", Some(10))]);
    let (reader, fake, _) = reader(&scratch, fake);
    let boxes = ok(reader.shared_mailboxes(true));
    assert_eq!((boxes[0].folders[0].id.as_str(), boxes[0].unread), ("1@ops", 4), "sent folder not counted");
    let page = ok(reader.messages("1@ops", 0, 50, false));
    assert_eq!(
        (page.rows[0].id.as_str(), page.rows[0].fid.as_str(), page.rows[0].mailbox.as_deref()),
        ("77@ops", "1@ops", Some("ops"))
    );
    assert_eq!(reader.cache().known_ids("1@ops"), ["77@ops"]);
    assert!(reader.cache().search("subject", 10, None).is_empty(), "shared mail stays out of own search");
    assert!(
        fake.calls.lock().unwrap_or_else(|e| e.into_inner()).contains(&"list 1@ops".to_owned()),
        "server gets the bare id plus mboxa"
    );
}

const PLAIN: &[u8] =
    b"From: Li <li@example.invalid>\r\nSubject: hello\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nbody text\r\n";

#[test]
fn documents_download_once_and_stay_parsed() {
    let scratch = Scratch::new("docs");
    let mut fake = Fake::default();
    fake.mime.insert("5".into(), PLAIN.to_vec());
    fake.pages.insert("1".into(), vec![summary("5", "1", Some(100))]);
    let (reader, fake, _) = reader(&scratch, fake);
    ok(reader.messages("1", 0, 50, false));
    let first = ok(reader.document("5"));
    assert_eq!(
        (first.doc.text.trim(), first.doc.headers.get("subject").map(|s| s[0].as_str())),
        ("body text", Some("hello"))
    );
    let again = ok(reader.document("5"));
    assert!(Arc::ptr_eq(&first, &again), "second open comes from memory");
    reader.clear_documents();
    ok(reader.document("5"));
    assert_eq!(fake.downloads.load(Ordering::SeqCst), 1, "source came from the encrypted cache");
}

fn crypto_fixture(name: &str) -> Vec<u8> {
    ok(std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-crypto/tests/fixtures").join(name)))
}

#[test]
fn encrypted_mail_is_locked_until_a_certificate_is_unlocked() {
    let scratch = Scratch::new("crypto");
    let mut fake = Fake::default();
    fake.mime.insert("9".into(), crypto_fixture("signed-then-encrypted.eml"));
    let (reader, _, crypto) = reader(&scratch, fake);
    let locked = ok(reader.document("9"));
    assert_eq!(locked.doc.encryption_state, EncryptionState::Locked);
    ok(crypto.unlock_bytes(&crypto_fixture("alice.pfx"), "hongyan-test", "alice.pfx", chrono::Utc::now()));
    let opened = ok(reader.document("9"));
    assert_eq!(opened.doc.encryption_state, EncryptionState::Decrypted, "a locked document was not kept");
    assert!(opened.signature.as_ref().is_some_and(|s| s.status == hy_crypto::SignatureStatus::Valid));
}

#[test]
fn oversized_mail_is_read_part_by_part() {
    let scratch = Scratch::new("parted");
    let mut fake = Fake::default();
    fake.too_large.push("8".into());
    fake.structure = ok(serde_json::from_value(json!({
        "html": {"id": "1"},
        "from": ["Li <li@example.invalid>"],
        "subject": "big one",
        "attachments": [
            {"id": "2", "contentType": "image/png", "contentId": "<logo>", "estimateSize": 10, "filename": "logo.png"},
            {"id": "3", "contentType": "application/zip", "estimateSize": 90000000, "filename": "huge.zip"}
        ]
    })));
    fake.parts.insert("1".into(), b"<p>see <img src=\"cid:logo\"></p>".to_vec());
    fake.parts.insert("2".into(), b"\x89PNG\r\n\x1a\nxxxx".to_vec());
    let (reader, fake, _) = reader(&scratch, fake);
    let doc = ok(reader.document("8"));
    assert!(doc.is_parted());
    assert_eq!(doc.doc.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["huge.zip"]);
    assert!(doc.doc.cid_resources.contains_key("logo"));
    assert!(
        !fake.calls.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|c| c == "part 8/3"),
        "attachments wait until opened"
    );
}

#[test]
fn prefetch_downloads_missing_bodies_only() {
    let scratch = Scratch::new("prefetch");
    let mut fake = Fake::default();
    for id in ["a", "b", "c"] {
        fake.mime.insert(id.into(), PLAIN.to_vec());
    }
    let (reader, fake, _) = reader(&scratch, fake);
    ok(reader.raw("a"));
    let ids: Vec<String> = ["a", "b", "c", "b"].iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(reader.prefetch(&ids, 12), 2);
    assert_eq!(fake.downloads.load(Ordering::SeqCst), 3);
    assert_eq!(reader.prefetch(&ids, 12), 0);
}
