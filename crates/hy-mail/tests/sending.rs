//! 发送用例：撤销发送、离线发件箱与补发、缺证书、共享邮箱无发信权、投递状态与撤回。

mod common;

use common::{Fake, Identity, Scratch, mail, ok};
use hy_core::model::MessageSummary;
use hy_core::{AppResult, ErrorCode};
use hy_mail::certs::Certificates;
use hy_mail::draft::{Draft, DraftStore};
use hy_mail::outbox::{Delivery, Outbox};
use hy_mail::send::Prepared;
use hy_mail::sending::{Sending, SentServer};
use hy_protocol::Mailbox;
use hy_protocol::delivery::{DeliveryRecord, RecallResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Default)]
struct Net {
    offline: AtomicBool,
    sent: AtomicUsize,
}

impl Delivery for Net {
    fn prepare(&self, _: &Draft) -> AppResult<Prepared> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(ErrorCode::NetworkError.into());
        }
        Ok(Prepared::new("c"))
    }
    fn deliver(&self, _: &Prepared, _: &Draft) -> AppResult<Value> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"code": "S_OK"}))
    }
    fn prepare_encrypted(&self, _: &Draft) -> AppResult<Prepared> {
        Ok(Prepared::new("c"))
    }
    fn submit_encrypted(&self, _: &Prepared, _: &[u8], _: &Draft) -> AppResult<Value> {
        Ok(json!({}))
    }
}

struct Sent;
impl SentServer for Sent {
    fn delivery_history(&self, _: &str, _: &Mailbox) -> AppResult<Vec<DeliveryRecord>> {
        let row = |to: &str, result| DeliveryRecord {
            to: to.into(),
            name: String::new(),
            result: Some(result),
            recall: None,
            recallable: result == 100,
            time: "t".into(),
        };
        Ok(vec![row("a@x.com", 100), row("b@x.com", 109)])
    }
    fn recall(&self, _: &str) -> AppResult<RecallResult> {
        Ok(RecallResult {
            cancelled: false,
            states: [("a@x.com".to_owned(), json!(2)), ("b@x.com".to_owned(), json!(5))].into(),
        })
    }
    fn scheduled_messages(&self, _: i64) -> AppResult<Vec<MessageSummary>> {
        Ok(Vec::new())
    }
    fn unschedule(&self, mid: &str) -> AppResult<String> {
        Ok(mid.to_owned())
    }
}

fn setup(scratch: &Scratch) -> (Sending, Arc<Net>, Arc<DraftStore>) {
    let (mail, _, _) = mail(scratch, Fake::default());
    let mail = Arc::new(mail);
    let net = Arc::new(Net::default());
    let drafts = Arc::new(DraftStore::new(&scratch.0.join("drafts"), Arc::new(Identity)));
    let outbox = Arc::new(Outbox::new(
        &scratch.0.join("sends"),
        Arc::new(Identity),
        net.clone(),
        Box::new(|_| Ok(b"x".to_vec())),
    ));
    let certificates = Arc::new(Certificates::new(mail.clone()));
    (Sending::new(mail, drafts.clone(), outbox, certificates, Arc::new(Sent)), net, drafts)
}

fn draft(id: &str) -> Draft {
    Draft {
        local_id: id.into(),
        mode: "new".into(),
        from_identity: "me@x.com".into(),
        to: vec!["a@x.com".into()],
        subject: format!("subject {id}"),
        body: "hi".into(),
        ..Draft::default()
    }
}

#[test]
fn undo_send_holds_the_draft_until_released() {
    let scratch = Scratch::new("sending-hold");
    let (sending, net, drafts) = setup(&scratch);
    let held = ok(sending.send(draft("d1"), 5, false));
    assert_eq!((held.state.as_str(), held.delay_ms, held.revision), ("Held", Some(5000), 1));
    assert_eq!(ok(drafts.load("d1")).revision, 1, "stored before anything else");
    assert_eq!(ok(sending.view()).held.len(), 1);
    assert_eq!(ok(sending.cancel("d1")).subject, "subject d1");
    assert_eq!(ok(sending.release("d1", 1)).state, "Cancelled");
    assert_eq!(net.sent.load(Ordering::SeqCst), 0);
    assert_eq!(sending.cancel("d1").err().map(|e| e.code), Some(ErrorCode::SendNotHeld));
    let again = ok(sending.send(ok(drafts.load("d1")), 5, false));
    let done = ok(sending.release("d1", again.revision));
    assert_eq!(done.state, "Accepted");
    assert!(done.accepted.is_some() && drafts.load("d1").is_err(), "the draft goes once it is accepted");
}

#[test]
fn offline_sends_wait_in_the_outbox_and_go_out_in_order() {
    let scratch = Scratch::new("sending-queue");
    let (sending, net, _) = setup(&scratch);
    net.offline.store(true, Ordering::SeqCst);
    assert_eq!(ok(sending.send(draft("q1"), 0, false)).state, "Queued");
    assert_eq!(ok(sending.send(draft("q2"), 0, false)).state, "Queued");
    assert_eq!(ok(sending.flush()).len(), 1, "stops at the first one still offline");
    net.offline.store(false, Ordering::SeqCst);
    let results = ok(sending.flush());
    assert_eq!(results.iter().map(|r| r.state.as_str()).collect::<Vec<_>>(), ["Accepted", "Accepted"]);
    assert!(ok(sending.view()).queued.is_empty());
}

#[test]
fn an_undone_send_never_goes_out_from_the_offline_outbox() {
    let scratch = Scratch::new("sending-undo-queued");
    let (sending, net, drafts) = setup(&scratch);
    net.offline.store(true, Ordering::SeqCst);
    assert_eq!(ok(sending.send(draft("u1"), 0, false)).state, "Queued");
    net.offline.store(false, Ordering::SeqCst);
    let held = ok(sending.send(ok(drafts.load("u1")), 5, false));
    assert_eq!(held.state, "Held");
    ok(sending.cancel("u1"));
    assert!(ok(sending.flush()).is_empty());
    assert_eq!(net.sent.load(Ordering::SeqCst), 0);
}

#[test]
fn checks_before_sending() {
    let scratch = Scratch::new("sending-checks");
    let (sending, net, _) = setup(&scratch);
    let mut nobody = draft("n");
    nobody.to.clear();
    assert_eq!(sending.send(nobody, 0, false).err().map(|e| e.code), Some(ErrorCode::RecipientRequired));
    let mut secret = draft("e");
    secret.encryption_required = true;
    let needs = ok(sending.send(secret.clone(), 0, true));
    assert_eq!((needs.state.as_str(), needs.missing.as_slice()), ("NeedsCertificates", &["a@x.com".to_owned()][..]));
    secret.revision = needs.revision;
    secret.signature_required = true;
    let needs_key = ok(sending.send(secret.clone(), 0, false));
    assert_eq!(needs_key.state, "NeedsSigningKey");
    secret.revision = needs_key.revision;
    secret.schedule_at =
        Some((chrono::Utc::now() + chrono::Duration::hours(1)).format("%Y-%m-%dT%H:%M:%SZ").to_string());
    assert_eq!(sending.send(secret, 0, true).err().map(|e| e.code), Some(ErrorCode::ScheduleEncryptedUnsupported));
    let mut past = draft("p");
    past.schedule_at = Some("2020-01-01T00:00:00Z".into());
    assert_eq!(sending.send(past, 0, false).err().map(|e| e.code), Some(ErrorCode::InvalidSchedule));
    assert_eq!(net.sent.load(Ordering::SeqCst), 0);
}

#[test]
fn delivery_status_and_recall_use_the_servers_codes() {
    let scratch = Scratch::new("sending-tracking");
    let (sending, _, _) = setup(&scratch);
    let status = ok(sending.delivery_status("m1"));
    assert_eq!((status.read, status.recallable, status.rows.len()), (1, true, 2));
    let recall = ok(sending.recall("m1"));
    assert_eq!(recall.recalled, 1);
    assert!(!recall.rows[1].recalled);
}

#[test]
fn a_draft_removed_during_flush_is_not_sent() {
    let scratch = Scratch::new("sending-flush-remove");
    let (sending, net, _) = setup(&scratch);
    net.offline.store(true, Ordering::SeqCst);
    assert_eq!(ok(sending.send(draft("f1"), 0, false)).state, "Queued");
    assert_eq!(ok(sending.send(draft("f2"), 0, false)).state, "Queued");
    net.offline.store(false, Ordering::SeqCst);
    ok(sending.remove_queued("f2"));
    let sent = ok(sending.flush());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].local_id, "f1");
    assert!(ok(sending.view()).queued.is_empty());
}
