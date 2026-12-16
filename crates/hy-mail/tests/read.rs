#![allow(clippy::field_reassign_with_default)] // 假服务器按测试逐项填写，更好读。
//! 列表与读信用例，用内存里的假服务器。

mod common;

use common::{Fake, Scratch, folder, mail, ok, summary};
use hy_core::consent::EncryptionState;
use hy_core::error::ErrorCode;
use hy_core::model::FolderRole;
use hy_protocol::client::SharedMailbox;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[test]
fn folders_fall_back_to_the_cache_offline() {
    let scratch = Scratch::new("folders");
    let mut fake = Fake::default();
    fake.folders.insert(
        String::new(),
        vec![folder("3", "已发送", Some(FolderRole::Sent), 0), folder("1", "收件箱", Some(FolderRole::Inbox), 2)],
    );
    let (reader, fake, _) = mail(&scratch, fake);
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
    fake.shared = std::sync::Mutex::new(vec![SharedMailbox {
        id: "ops".into(),
        email: "ops@example.invalid".into(),
        name: "Ops".into(),
        send: true,
        rw: false,
        recallable: false,
    }]);
    fake.folders.insert(
        "@ops".into(),
        vec![folder("1", "收件箱", Some(FolderRole::Inbox), 4), folder("3", "已发送", Some(FolderRole::Sent), 9)],
    );
    fake.pages.insert("1@ops".into(), vec![summary("77", "1", Some(10))]);
    let (reader, fake, _) = mail(&scratch, fake);
    let boxes = ok(reader.shared_mailboxes(true));
    assert_eq!((boxes[0].folders[0].id.as_str(), boxes[0].unread), ("1@ops", 4), "sent folder not counted");
    let page = ok(reader.messages("1@ops", 0, 50, false));
    assert_eq!(
        (page.rows[0].id.as_str(), page.rows[0].fid.as_str(), page.rows[0].mailbox.as_deref()),
        ("77@ops", "1@ops", Some("ops"))
    );
    assert_eq!(reader.cache().known_ids("1@ops"), ["77@ops"]);
    assert!(reader.cache().search("subject", 10, None).is_empty(), "shared mail stays out of own search");
    assert!(fake.calls().contains(&"list 1@ops".to_owned()), "server gets the bare id plus mboxa");
}

const PLAIN: &[u8] =
    b"From: Li <li@example.invalid>\r\nSubject: hello\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nbody text\r\n";

#[test]
fn documents_download_once_and_stay_parsed() {
    let scratch = Scratch::new("docs");
    let mut fake = Fake::default();
    fake.mime.insert("5".into(), PLAIN.to_vec());
    fake.pages.insert("1".into(), vec![summary("5", "1", Some(100))]);
    let (reader, fake, _) = mail(&scratch, fake);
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
    let (reader, _, crypto) = mail(&scratch, fake);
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
    let (reader, fake, _) = mail(&scratch, fake);
    let doc = ok(reader.document("8"));
    assert!(doc.is_parted());
    assert_eq!(doc.doc.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["huge.zip"]);
    assert!(doc.doc.cid_resources.contains_key("logo"));
    assert!(!fake.calls().iter().any(|c| c == "part 8/3"), "attachments wait until opened");
}

#[test]
fn prefetch_downloads_missing_bodies_only() {
    let scratch = Scratch::new("prefetch");
    let mut fake = Fake::default();
    for id in ["a", "b", "c"] {
        fake.mime.insert(id.into(), PLAIN.to_vec());
    }
    let (reader, fake, _) = mail(&scratch, fake);
    ok(reader.raw("a"));
    let ids: Vec<String> = ["a", "b", "c", "b"].iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(reader.prefetch(&ids, 12), 2);
    assert_eq!(fake.downloads.load(Ordering::SeqCst), 3);
    assert_eq!(reader.prefetch(&ids, 12), 0);
}

#[test]
fn revoked_shared_mail_is_gone_from_memory_and_disk() {
    let scratch = Scratch::new("revoke");
    let mut fake = Fake::default();
    fake.shared = std::sync::Mutex::new(vec![SharedMailbox {
        id: "ops".into(),
        email: "ops@example.invalid".into(),
        name: "Ops".into(),
        send: false,
        rw: true,
        recallable: false,
    }]);
    fake.mime.insert("77".into(), PLAIN.to_vec());
    let (mail, fake, _) = mail(&scratch, fake);
    ok(mail.shared_mailboxes(true));
    ok(mail.document("77@ops"));
    assert!(mail.cache().has_body("77@ops"));
    fake.shared.lock().unwrap_or_else(|e| e.into_inner()).clear();
    assert!(ok(mail.shared_mailboxes(true)).is_empty());
    assert!(!mail.cache().has_body("77@ops"), "body dropped from disk");
    // 内存里的已解析结果也没了：再读就当作本人邮件的 id 去下载，服务器上没有这封。
    assert!(mail.document("77@ops").is_err());
}

#[test]
fn outer_headers_are_authoritative() {
    use base64::Engine;
    // 内层伪造了 Reply-To 和 Cc；签名不成立也照样显示内容，但头必须以外层为准。
    let signature = base64::engine::general_purpose::STANDARD.encode(crypto_fixture("signed-detached.der"));
    let raw = format!(
        "From: Boss <boss@example.invalid>\r\nTo: me@example.invalid\r\nSubject: Report\r\n\
         Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=sha-256; boundary=\"sigx\"\r\n\r\n\
         --sigx\r\nContent-Type: text/plain\r\nReply-To: evil@example.invalid\r\nCc: evil@example.invalid\r\n\r\nplease reply\r\n\
         --sigx\r\nContent-Type: application/pkcs7-signature\r\nContent-Transfer-Encoding: base64\r\n\r\n{signature}\r\n--sigx--\r\n"
    );
    let doc = ok(hy_mail::read::parse(raw.as_bytes(), "x", &hy_crypto::CryptoService::new()));
    assert!(doc.signature.is_some(), "the signed layer was unwrapped");
    assert!(!doc.doc.headers.contains_key("reply-to") && !doc.doc.headers.contains_key("cc"));
    assert_eq!(doc.doc.headers.get("from").map(|v| v[0].as_str()), Some("Boss <boss@example.invalid>"));
}

#[test]
fn attachments_are_served_and_previewed() {
    let scratch = Scratch::new("attach");
    let mut fake = Fake::default();
    let raw = "From: a@example.invalid\r\nSubject: files\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
               --b\r\nContent-Type: text/plain\r\n\r\nsee attached\r\n\
               --b\r\nContent-Type: text/plain; name=\"notes.md\"\r\nContent-Disposition: attachment; filename=\"notes.md\"\r\n\r\n# notes\r\n\
               --b--\r\n";
    fake.mime.insert("5".into(), raw.as_bytes().to_vec());
    let (mail, _, _) = mail(&scratch, fake);
    let doc = ok(mail.document("5"));
    let part = doc.doc.attachments.first().map(|a| a.part_id.clone()).unwrap_or_default();
    let file = ok(mail.attachment("5", &part));
    assert_eq!(file.name, "notes.md");
    let preview = ok(mail.attachment_preview("5", &part, None));
    assert!(matches!(preview, hy_mail::attachments::Preview::Text { ref text, .. } if text.starts_with("# notes")));
    assert_eq!(mail.attachment("5", "nope").err().map(|e| e.code), Some(ErrorCode::MessageUnavailable));
    assert_eq!(mail.attachment("5", "invite.ics").err().map(|e| e.code), Some(ErrorCode::MessageUnavailable));
}

#[test]
fn message_view_shows_people_attachments_and_marks_read_once() {
    let scratch = Scratch::new("view");
    let mut fake = Fake::default();
    fake.folders.insert(String::new(), vec![folder("1", "收件箱", Some(FolderRole::Inbox), 1)]);
    let mut row = summary("5", "1", Some(10));
    row.flags.insert("read".into(), false.into());
    fake.pages.insert("1".into(), vec![row]);
    let raw = "From: \"Li, Si\" <li@example.invalid>\r\nTo: me@example.invalid\r\nSubject: hello\r\n\
               Content-Type: text/html\r\n\r\n<p>hi</p><img src=\"https://t.example/x.gif\">\r\n";
    fake.mime.insert("5".into(), raw.as_bytes().to_vec());
    let (mail, fake, _) = mail(&scratch, fake);
    ok(mail.folders(true));
    ok(mail.messages("1", 0, 50, false));
    let view = ok(mail.message_view("5"));
    assert_eq!(view.from.first().map(|p| p.name.as_str()), Some("Li, Si"));
    assert_eq!(view.subject, "hello");
    assert!(view.has_remote_images && !view.server_draft && view.invitation.is_none());
    assert!(mail.mark_read_on_open("5"));
    assert!(!mail.mark_read_on_open("5"), "already read: nothing sent");
    assert_eq!(fake.calls().iter().filter(|c| c.starts_with("flags 5 ")).count(), 1);
}
