//! 撤回、取消定时、会议邀请、证书目录（对应原 test_desktop_recall / test_schedule / test_invitation）。

mod common;

use common::*;
use hy_core::ErrorCode;
use hy_protocol::delivery::InviteAnswer;
use serde_json::json;

#[test]
fn recall_cancels_queued_delivery_first() {
    let (c, script) =
        client(vec![ok(r#"{"code":"S_OK","var":[{"id":"m1","tinfo":"q:123"}]}"#), ok(r#"{"code":"S_OK"}"#)]);
    let r = c.recall("m1").unwrap_or_else(|e| panic!("{e}"));
    assert!(r.cancelled && r.states.is_empty());
    assert_eq!(body(&script, 1), json!({"tinfo": "q:123", "mid": "m1"}));
}

#[test]
fn recall_falls_back_to_recall_message_with_tid() {
    let (c, script) = client(vec![
        ok(r#"{"code":"S_OK","var":[{"id":"m1","tinfo":"q:123"}]}"#),
        ok(r#"{"code":"FA_MAIL_NOT_FOUND"}"#),
        ok(r#"{"code":"S_OK","var":{"a@x.com":0,"note":1}}"#),
    ]);
    let r = c.recall("m1").unwrap_or_else(|e| panic!("{e}"));
    assert!(!r.cancelled);
    assert_eq!(r.states.keys().collect::<Vec<_>>(), ["a@x.com"]);
    assert_eq!(body(&script, 2), json!({"mid": "m1", "tid": "123"}));
}

#[test]
fn recall_refusals_map_to_fixed_codes() {
    for (code, expected) in [
        ("FA_UNSUPPORT_RECALL", ErrorCode::RecallUnsupported),
        ("FA_MAIL_EXPIRED", ErrorCode::RecallExpired),
        ("FS_MTA7504", ErrorCode::RecallLater),
        ("FA_OTHER", ErrorCode::RecallUnconfirmed),
    ] {
        let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":[{"id":"m1"}]}"#), ok(&format!(r#"{{"code":"{code}"}}"#))]);
        assert_eq!(c.recall("m1").err().map(|e| e.code), Some(expected), "{code}");
    }
    let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":[{"id":"m1"}]}"#), ok(r#"{"code":"S_OK","var":{}}"#)]);
    assert_eq!(c.recall("m1").err().map(|e| e.code), Some(ErrorCode::RecallUnconfirmed), "no per-recipient answer");
    let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":[]}"#)]);
    assert_eq!(c.recall("m1").err().map(|e| e.code), Some(ErrorCode::RecallNotFound));
}

#[test]
fn invitation_answer_sends_calendar_record_then_marks_mail() {
    let (c, script) = client(vec![
        ok(r#"{"code":"S_OK","var":{"calendar":{"calUid":"u1","calFid":3,"meetingRequest":{"exceptionDate":""}}}}"#),
        ok(r#"{"code":"S_OK"}"#),
        ok(r#"{"code":"FA_OTHER"}"#),
    ]);
    c.respond_invitation("m1", InviteAnswer::Accept).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(body(&script, 1), json!({"eventId": "u1", "type": 3, "inform": true, "fid": 3}));
    assert_eq!(body(&script, 2), json!({"ids": ["m1"], "attrs": {"partStat": 3}}));
    let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":{}}"#)]);
    assert_eq!(
        c.respond_invitation("m1", InviteAnswer::Decline).err().map(|e| e.code),
        Some(ErrorCode::InviteUnavailable)
    );
    assert!(InviteAnswer::parse("maybe").is_err());
}

#[test]
fn certificates_are_keyed_by_lowercase_address() {
    let (c, _) =
        client(vec![ok(r#"{"code":"S_OK","var":{"A@X.com":{"publicKey":"MIIB"},"b@y.com":{"publicKey":""}}}"#)]);
    let certs = c.public_certificates(&["a@x.com".into(), "b@y.com".into()]).unwrap_or_default();
    assert_eq!(certs.into_iter().collect::<Vec<_>>(), [("a@x.com".to_owned(), "MIIB".to_owned())]);
}

#[test]
fn unschedule_requires_the_mail_to_be_scheduled() {
    let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":[{"id":"d1","flags":{}}]}"#)]);
    assert_eq!(c.unschedule("d1").err().map(|e| e.code), Some(ErrorCode::NotScheduled));
}

#[test]
fn recall_without_recipient_answers_is_unconfirmed() {
    let (c, _) = client(vec![ok(r#"{"code":"S_OK","var":[{"id":"m1"}]}"#), ok(r#"{"code":"S_OK","var":{"note":1}}"#)]);
    assert_eq!(c.recall("m1").err().map(|e| e.code), Some(ErrorCode::RecallUnconfirmed));
}

#[test]
fn unschedule_fails_if_the_new_draft_is_still_scheduled() {
    let scheduled = r#"{"code":"S_OK","var":[{"id":"d1","flags":{"scheduleDelivery":true}}]}"#;
    let (c, _) = client(vec![
        ok(scheduled),
        ok(r#"{"code":"S_OK","var":{"id":"c1","subject":"s","scheduleDate":"2026-12-20 08:00:00"}}"#),
        ok(r#"{"code":"S_OK","draftId":"d2"}"#),
        ok(r#"{"code":"S_OK","var":[{"id":"d2","flags":{"scheduleDelivery":true}}]}"#),
    ]);
    assert_eq!(c.unschedule("d1").err().map(|e| e.code), Some(ErrorCode::ScheduleUnconfirmed));
    let (c, script) = client(vec![
        ok(scheduled),
        ok(r#"{"code":"S_OK","var":{"id":"c1","subject":"s","scheduleDate":"2026-12-20 08:00:00","other":1}}"#),
        ok(r#"{"code":"S_OK","draftId":"d2"}"#),
        ok(r#"{"code":"S_OK","var":[{"id":"d2","flags":{}}]}"#),
    ]);
    assert_eq!(c.unschedule("d1").ok().as_deref(), Some("d2"));
    let save = body(&script, 2);
    assert_eq!(save["attrs"], json!({"subject": "s", "scheduleDate": null}));
}

#[test]
fn preencoded_delivery_refuses_unsafe_field_names() {
    let (c, script) = client(vec![]);
    for name in ["a\"\r\nX: 1", "lettercontent", ""] {
        assert_eq!(
            c.deliver_preencoded("c1", &[(name, "v")], "MIME").err().map(|e| e.code),
            Some(ErrorCode::InvalidRequest)
        );
    }
    assert!(requests(&script).is_empty());
}
