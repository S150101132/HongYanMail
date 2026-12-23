//! 发件记录的状态机：同一版本只发一次、准备失败可重发、结果不确定不重发、中断恢复。

mod common;

use common::{Identity, Scratch, ok};
use hy_core::{AppResult, ErrorCode};
use hy_mail::draft::Draft;
use hy_mail::outbox::{Delivery, Outbox};
use hy_mail::send::Prepared;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct FakeDelivery {
    delivered: AtomicUsize,
    fail_prepare: Mutex<Option<ErrorCode>>,
    fail_deliver: Mutex<bool>,
}

impl Delivery for FakeDelivery {
    fn prepare(&self, _: &Draft) -> AppResult<Prepared> {
        if let Some(code) = *self.fail_prepare.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err(code.into());
        }
        Ok(Prepared::new("c1"))
    }
    fn deliver(&self, _: &Prepared, _: &Draft) -> AppResult<Value> {
        self.delivered.fetch_add(1, Ordering::SeqCst);
        if *self.fail_deliver.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err(ErrorCode::NetworkError.into());
        }
        Ok(json!({"code": "S_OK"}))
    }
    fn prepare_encrypted(&self, _: &Draft) -> AppResult<Prepared> {
        Ok(Prepared::new("c2"))
    }
    fn submit_encrypted(&self, _: &Prepared, payload: &[u8], _: &Draft) -> AppResult<Value> {
        assert!(payload.starts_with(b"SMIME"));
        self.delivered.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"code": "S_OK"}))
    }
}

fn draft(rev: i64) -> Draft {
    Draft {
        local_id: "d1".into(),
        revision: rev,
        mode: "new".into(),
        from_identity: "me@example.com".into(),
        to: vec!["a@example.com".into()],
        subject: "s".into(),
        body: "b".into(),
        ..Draft::default()
    }
}

fn outbox(scratch: &Scratch, fake: &Arc<FakeDelivery>) -> Outbox {
    Outbox::new(&scratch.0.join("sends"), Arc::new(Identity), fake.clone(), Box::new(|_| Ok(b"SMIME-message".to_vec())))
}

#[test]
fn one_version_is_sent_once() {
    let scratch = Scratch::new("outbox-once");
    let fake = Arc::new(FakeDelivery::default());
    let ob = outbox(&scratch, &fake);
    let job = ok(ob.request_send(&draft(1)));
    assert_eq!(job.state, "Accepted");
    assert_eq!(ok(ob.request_send(&draft(1))).local_id, job.local_id);
    assert_eq!(fake.delivered.load(Ordering::SeqCst), 1);
    // 重新打开后仍然认得这个版本。
    let again = outbox(&scratch, &fake);
    ok(again.request_send(&draft(1)));
    assert_eq!(fake.delivered.load(Ordering::SeqCst), 1);
    let mut smime = draft(2);
    smime.encryption_required = true;
    let job = ok(again.request_send(&smime));
    assert!(job.encrypted && job.payload_digest.is_some() && job.state == "Accepted");
}

#[test]
fn failures_before_submitting_can_be_retried_unsure_ones_cannot() {
    let scratch = Scratch::new("outbox-fail");
    let fake = Arc::new(FakeDelivery::default());
    let ob = outbox(&scratch, &fake);
    *fake.fail_prepare.lock().unwrap_or_else(|e| e.into_inner()) = Some(ErrorCode::NetworkError);
    let failed = ok(ob.request_send(&draft(1)));
    assert_eq!((failed.state.as_str(), failed.failure_code.as_deref()), ("Failed", Some("NETWORK_ERROR")));
    *fake.fail_prepare.lock().unwrap_or_else(|e| e.into_inner()) = Some(ErrorCode::SessionExpired);
    assert_eq!(ob.request_send(&draft(1)).err().map(|e| e.code), Some(ErrorCode::SessionExpired));
    *fake.fail_prepare.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *fake.fail_deliver.lock().unwrap_or_else(|e| e.into_inner()) = true;
    let unsure = ok(ob.request_send(&draft(1)));
    assert_eq!(unsure.state, "Unknown");
    assert_eq!(ok(ob.request_send(&draft(1))).local_id, unsure.local_id, "never resent by itself");
    *fake.fail_deliver.lock().unwrap_or_else(|e| e.into_inner()) = false;
    assert_eq!(
        ok(ob.request_send(&draft(2))).local_id,
        unsure.local_id,
        "a new version waits until the user checked 已发送"
    );
    assert_eq!(ob.review_jobs().len(), 1);
    ok(ob.dismiss(&unsure.local_id));
    assert!(ob.review_jobs().is_empty());
    assert_eq!(ob.dismiss(&unsure.local_id).err().map(|e| e.code), Some(ErrorCode::InvalidMailAction));
    assert_eq!(ok(ob.request_send(&draft(3))).state, "Accepted");
    let mut nobody = draft(5);
    nobody.to.clear();
    assert_eq!(ok(ob.request_send(&nobody)).failure_code.as_deref(), Some("RECIPIENT_REQUIRED"));
}

#[test]
fn an_interrupted_send_is_unknown_after_restart() {
    let scratch = Scratch::new("outbox-recover");
    let dir = scratch.0.join("sends");
    ok(std::fs::create_dir_all(&dir));
    let job = |id: &str, state: &str| {
        json!({"local_id": id, "draft": draft(1), "state": state, "compose_id": null, "submitted_at": null,
               "payload": null, "payload_digest": null, "envelope_recipients": [], "encrypted": false, "failure_code": null})
    };
    ok(std::fs::write(dir.join("j1.bin"), job("j1", "Submitting").to_string()));
    ok(std::fs::write(dir.join("j2.bin"), job("j2", "Preparing").to_string()));
    let mut legacy = job("j3", "Reviewed");
    legacy["envelope_recipients"] = Value::Null;
    legacy["draft"]["local_id"] = json!("d9");
    legacy["draft"]["reply_mailbox"] = Value::Null;
    legacy["draft"]["server_draft_id"] = Value::Null;
    ok(std::fs::write(dir.join("j3.bin"), legacy.to_string()));
    ok(std::fs::write(dir.join("j4.bin"), b"not json"));
    let fake = Arc::new(FakeDelivery::default());
    let ob = outbox(&scratch, &fake);
    assert_eq!(ok(ob.load("j1")).state, "Unknown");
    assert_eq!(ok(ob.load("j2")).state, "Failed");
    assert_eq!(ok(ob.load("j3")).state, "Reviewed", "legacy nulls load");
    assert_eq!(ob.unreadable(), ["j4"]);
    assert_eq!(ok(ob.request_send(&draft(1))).local_id, "j1", "the unsure version is not sent again");
    assert_eq!(fake.delivered.load(Ordering::SeqCst), 0);
}

/// 目录只省去重读：改过的记录要重读，中断的照样恢复，目录坏了就重建。
#[test]
fn the_index_never_outlives_the_records() {
    let scratch = Scratch::new("outbox-index");
    let fake = Arc::new(FakeDelivery::default());
    let ob = outbox(&scratch, &fake);
    let sent = ok(ob.request_send(&draft(1)));
    let dir = scratch.0.join("sends");
    let index = dir.join("index.dat");
    assert!(index.exists());
    // 上次停在提交中：记录变了，目录里还是旧的。
    let file = dir.join(format!("{}.bin", sent.local_id));
    let mut job: Value = ok(serde_json::from_slice(&ok(std::fs::read(&file))));
    job["state"] = json!("Submitting");
    ok(std::fs::write(&file, job.to_string()));
    let again = outbox(&scratch, &fake);
    assert_eq!(again.review_jobs().len(), 1);
    assert_eq!(ok(again.load(&sent.local_id)).state, "Unknown");
    // 原件一时读不出：仍然认得它，不会再发，也不重复提醒。
    let kept = ok(std::fs::read(&file));
    ok(std::fs::write(&file, b"busy"));
    assert!(again.request_send(&draft(1)).is_err() && again.request_send(&draft(2)).is_err());
    assert_eq!((again.review_jobs().len(), again.unreadable().len()), (1, 0));
    assert!(outbox(&scratch, &fake).request_send(&draft(2)).is_err());
    assert_eq!(fake.delivered.load(Ordering::SeqCst), 1);
    ok(std::fs::write(&file, kept));
    // 目录坏了：照样认得发过的版本，不再发。
    ok(std::fs::write(&index, b"broken"));
    let third = outbox(&scratch, &fake);
    assert_eq!(ok(third.request_send(&draft(1))).local_id, sent.local_id);
    assert_eq!(fake.delivered.load(Ordering::SeqCst), 1);
    // 记录没了，目录里也不留。
    ok(std::fs::remove_file(&file));
    assert!(third.review_jobs().is_empty());
}
