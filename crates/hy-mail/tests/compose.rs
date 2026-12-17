//! 草稿库（旧文件兼容、版本冲突）、回复收件人、S/MIME 组装（用测试证书读回来）。

mod common;

use common::{Scratch, ok};
use hy_core::ErrorCode;
use hy_core::consent::EncryptionState;
use hy_crypto::{Cert, CryptoService, SignatureStatus, TrustStatus};
use hy_mail::draft::{Draft, DraftStore, Headers, reply_plan};
use hy_mail::smime::{build_encrypted, build_signed};
use std::path::Path;
use std::sync::Arc;

fn fixture(name: &str) -> Vec<u8> {
    ok(std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../hy-crypto/tests/fixtures").join(name)))
}

#[test]
fn drafts_written_by_the_old_client_load_and_stale_saves_are_refused() {
    let scratch = Scratch::new("drafts");
    let dir = scratch.0.join("drafts");
    ok(std::fs::create_dir_all(&dir));
    // 原系统 draft_dict 的形状（部分字段缺省）。
    let old = r#"{"local_id":"abc","revision":3,"mode":"new","from_identity":"me@example.com","to":["a@example.com"],
        "cc":[],"bcc":[],"subject":"旧草稿","body":"hi","reference_headers":{},"encryption_required":false,
        "reply_source_id":null,"reply_mailbox":null,"attachments":[{"name":"a.txt","media_type":"text/plain","payload":"aGk="}],"is_html":false}"#;
    ok(std::fs::write(dir.join("abc.bin"), old));
    ok(std::fs::write(dir.join("broken.bin"), b"\x00not json"));
    let store = DraftStore::new(&dir, Arc::new(common::Identity));
    let draft = ok(store.load("abc"));
    assert_eq!(
        (draft.revision, draft.subject.as_str(), draft.attachments[0].payload.as_slice()),
        (3, "旧草稿", &b"hi"[..])
    );
    let rows = store.summaries();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|r| r.local_id == "broken" && r.subject.contains("无法读取")));
    let mut older = draft.clone();
    older.revision = 2;
    assert_eq!(store.save(&older).err().map(|e| e.code), Some(ErrorCode::StaleRevision));
    let mut changed = draft.clone();
    changed.subject = "另一个窗口".into();
    assert_eq!(store.save(&changed).err().map(|e| e.code), Some(ErrorCode::StaleRevision));
    changed.revision = 4;
    assert_eq!(ok(store.save(&changed)), 4);
    assert_eq!(store.load("../x").err().map(|e| e.code), Some(ErrorCode::InvalidLocalId));
    ok(store.delete("abc"));
    assert_eq!(store.load("abc").err().map(|e| e.code), Some(ErrorCode::DraftUnavailable));
}

fn headers(pairs: &[(&str, &str)]) -> Headers {
    let mut h = Headers::new();
    for (k, v) in pairs {
        h.entry((*k).to_owned()).or_default().push((*v).to_owned());
    }
    h
}

#[test]
fn replies_go_to_the_right_people() {
    let me = vec!["me@example.com".to_owned()];
    let original = headers(&[
        ("from", "Li <li@example.com>"),
        ("to", "me@example.com, Wang <wang@example.com>"),
        ("cc", "LI@example.com, zhao@example.com"),
        ("subject", "RE: 报价"),
        ("message-id", "<m1@example.com>"),
        ("references", "<m0@example.com>"),
    ]);
    let one = ok(reply_plan(&original, &me, false, Some("ME@example.com")));
    assert_eq!(
        (one.identity.as_str(), one.to.as_slice(), one.subject.as_str()),
        ("ME@example.com", &["li@example.com".to_owned()][..], "RE: 报价")
    );
    assert_eq!(one.reference_headers.get("References").map(String::as_str), Some("<m0@example.com> <m1@example.com>"));
    let all = ok(reply_plan(&original, &me, true, None));
    assert_eq!(all.to, ["li@example.com", "wang@example.com"]);
    assert_eq!(all.cc, ["zhao@example.com"], "own and duplicate addresses are dropped");
    // 自己发出的邮件：回复给原收件人。
    let mine = headers(&[("from", "me@example.com"), ("to", "wang@example.com"), ("subject", "x")]);
    let back = ok(reply_plan(&mine, &me, false, None));
    assert_eq!((back.to.as_slice(), back.subject.as_str()), (&["wang@example.com".to_owned()][..], "Re: x"));
    assert!(back.reference_headers.is_empty());
}

fn alice() -> (CryptoService, String) {
    let crypto = CryptoService::new();
    ok(crypto.unlock_bytes(&fixture("alice.pfx"), "hongyan-test", "alice.pfx", chrono::Utc::now()));
    let email = crypto.unlocked_entries(chrono::Utc::now())[0].emails[0].clone();
    (crypto, email)
}

fn draft(email: &str) -> Draft {
    Draft {
        local_id: "d1".into(),
        revision: 1,
        mode: "new".into(),
        from_identity: email.into(),
        to: vec![email.into()],
        bcc: vec!["hidden@example.com".into()],
        subject: "加密测试".into(),
        body: "<p>机密内容</p>".into(),
        is_html: true,
        ..Draft::default()
    }
}

#[test]
fn encrypted_and_signed_mail_opens_with_the_recipient_key() {
    let (crypto, email) = alice();
    let now = chrono::Utc::now();
    let signer = ok(crypto.signing_identity(&email, now));
    let cert = ok(Cert::from_der(&fixture("alice.cer")).map_err(hy_core::AppError::new));
    let info = cert.describe(TrustStatus::Directory, now);
    let raw = ok(build_encrypted(&draft(&email), &[info], "Alice", Some(&signer), now));
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("x-cm-smime: encrypted") && !text.contains("机密") && !text.contains("hidden@"));
    let doc = ok(hy_mail::read::parse(&raw, "x", &crypto));
    assert_eq!(doc.doc.encryption_state, EncryptionState::Decrypted);
    assert!(doc.doc.text.contains("机密内容"), "{}", doc.doc.text);
    assert_eq!(doc.signature.map(|s| s.status), Some(SignatureStatus::Valid));
}

#[test]
fn signed_only_mail_verifies_and_shows_the_body() {
    let (crypto, email) = alice();
    let now = chrono::Utc::now();
    let signer = ok(crypto.signing_identity(&email, now));
    let mut d = draft(&email);
    d.attachments.push(hy_core::attachment::DraftAttachment {
        name: "说明.txt".into(),
        media_type: "text/plain".into(),
        payload: "附件".as_bytes().to_vec(),
    });
    let raw = ok(build_signed(&d, &signer, "", now));
    assert!(String::from_utf8_lossy(&raw).contains("multipart/signed"));
    let doc = ok(hy_mail::read::parse(&raw, "x", &crypto));
    assert!(doc.doc.text.contains("机密内容"));
    assert_eq!(doc.signature.map(|s| s.status), Some(SignatureStatus::Valid));
    assert!(doc.doc.attachments.iter().any(|a| a.name == "说明.txt"));
}

#[test]
fn the_outbox_builder_needs_every_certificate_and_checks_their_addresses() {
    use base64::Engine;
    use hy_mail::certs::Certificates;
    use hy_mail::smime::SmimeBuilder;
    let b64 = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
    let alice_cer = fixture("alice.cer");
    let alice = ok(Cert::from_der(&alice_cer).map_err(hy_core::AppError::new)).emails()[0].clone();
    let scratch = Scratch::new("smime-builder");
    let mut fake = common::Fake::default();
    fake.certs.insert(alice.clone(), b64(&alice_cer));
    // 目录给 eve 返回了 bob 的证书：地址不符，不能用。
    fake.certs.insert("eve@example.com".into(), b64(&fixture("bob.cer")));
    let (mail, _, crypto) = common::mail(&scratch, fake);
    ok(crypto.unlock_bytes(&fixture("alice.pfx"), "hongyan-test", "alice.pfx", chrono::Utc::now()));
    let mail = Arc::new(mail);
    let certificates = Arc::new(Certificates::new(mail.clone()));
    let coverage = ok(certificates.coverage(&[alice.clone(), "eve@example.com".into()]));
    assert_eq!((coverage.covered.len(), coverage.missing.as_slice()), (1, &["eve@example.com".to_owned()][..]));
    let builder = SmimeBuilder { mail: mail.clone(), certificates, display_name: String::new() };
    let mut d = draft(&alice);
    d.encryption_required = true;
    d.bcc.clear();
    let raw = ok(builder.build(&d));
    assert!(String::from_utf8_lossy(&raw).contains("enveloped-data"));
    d.to.push("eve@example.com".into());
    assert_eq!(builder.build(&d).err().map(|e| e.code), Some(ErrorCode::RecipientCertMissing));
    let mut signed_only = draft(&alice);
    signed_only.signature_required = true;
    assert!(String::from_utf8_lossy(&ok(builder.build(&signed_only))).contains("multipart/signed"));
    signed_only.from_identity = "someone@example.com".into();
    assert!(builder.build(&signed_only).is_err(), "never signs as another address");
}
