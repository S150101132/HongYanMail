//! 传输层行为基线（对应原 tests/test_coremail_transport.py）。

mod common;

use common::*;
use hy_core::ErrorCode;
use hy_protocol::http::{Failure, Method, Response};
use hy_protocol::{Func, Outcome};
use serde_json::json;

#[test]
fn public_form_is_submitted_with_fixed_device_and_blank_tokens() {
    let page = include_str!("fixtures/public-login-form.html");
    let (s, script) = session(vec![ok(page), redirect("main.jsp?sid=own-test-session"), ok("ok")]);
    s.login(" wangbiao@inspur.com ", "test-secret").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.sid().as_deref(), Some("own-test-session"));
    let reqs = requests(&script);
    assert_eq!(reqs[1].method, Method::Post);
    assert!(reqs[1].url.starts_with("https://newmail.inspur.com/coremail/index.jsp"));
    let f = form(&reqs[1]);
    let get = |k: &str| f.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("locale"), Some("zh_CN"));
    assert_eq!(get("uid"), Some("wangbiao@inspur.com"));
    assert_eq!(get("password"), Some("test-secret"));
    assert_eq!(get("signature"), Some(""));
    assert_eq!(get("authorizeDevice"), Some(""));
    let device: serde_json::Value = serde_json::from_str(get("device").unwrap_or("{}")).unwrap_or_default();
    assert_eq!(device["deviceType"], "Webmail");
    // 302 后的 GET 不带正文。
    assert_eq!(reqs[2].method, Method::Get);
    assert!(reqs[2].body.is_empty());
    s.close();
    assert!(!s.is_signed_in());
}

#[test]
fn cross_origin_form_never_receives_credentials() {
    let page =
        r#"<form class="j-login-form" action="https://evil.test/login"><input name="password" type="password"></form>"#;
    let (s, script) = session(vec![ok(page)]);
    assert_eq!(s.login("uid", "test-secret").map_err(|e| e.code), Err(ErrorCode::UnsafeOrigin));
    assert_eq!(requests(&script).len(), 1);
}

#[test]
fn cross_origin_or_plain_http_redirect_is_blocked_before_following() {
    for target in ["https://evil.test/a", "http://newmail.inspur.com/a"] {
        let (s, script) = session(vec![redirect(target)]);
        assert_eq!(s.login("uid", "pw").map_err(|e| e.code), Err(ErrorCode::UnsafeOrigin));
        assert_eq!(requests(&script).len(), 1);
    }
}

#[test]
fn login_without_session_stops_after_single_attempt() {
    let (s, script) = session(vec![ok(SIMPLE_FORM), ok("MFA test-secret")]);
    let err = s.login("uid", "test-secret").err().map(|e| e.code);
    assert_eq!(err, Some(ErrorCode::AuthChallenge));
    assert_eq!(requests(&script).len(), 2);
    assert!(!s.is_signed_in());
}

#[test]
fn session_from_own_x_object_or_cookie() {
    let (s, _) = session(vec![
        ok(SIMPLE_FORM),
        ok("<script>var X = {$: 'main', v: 'build', s: 'own-object-session', r: '/coremail'};</script>"),
    ]);
    s.login("uid", "pw").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.sid().as_deref(), Some("own-object-session"));

    let with_cookie = Ok(Response {
        status: 200,
        headers: vec![("Set-Cookie".into(), "Coremail.sid=cookie-sid; Path=/coremail".into())],
        body: b"ok".to_vec(),
    });
    let (s, _) = session(vec![ok(SIMPLE_FORM), with_cookie]);
    s.login("uid", "pw").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.sid().as_deref(), Some("cookie-sid"));
    assert_eq!(s.cookie_header(), "Coremail.sid=cookie-sid");
}

#[test]
fn login_follows_literal_javascript_entry_redirect() {
    let page = Ok(Response {
        status: 200,
        headers: vec![],
        body: b"<script>window.location.replace('/coremail/XT/index.jsp?sid=own-js-session');</script>".to_vec(),
    });
    let (s, script) = session(vec![ok(SIMPLE_FORM), page, ok("authenticated application")]);
    s.login("uid", "secret-password").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.sid().as_deref(), Some("own-js-session"));
    let reqs = requests(&script);
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[2].url, "https://newmail.inspur.com/coremail/XT/index.jsp?sid=own-js-session");
    assert_eq!(reqs[2].method, Method::Get);
}

#[test]
fn javascript_redirect_cannot_send_session_to_another_origin() {
    let (s, script) = session(vec![
        ok(SIMPLE_FORM),
        ok("<script>location.replace('https://evil.test/coremail/XT/index.jsp?sid=secret');</script>"),
    ]);
    assert_eq!(s.login("uid", "pw").map_err(|e| e.code), Err(ErrorCode::UnsafeOrigin));
    assert_eq!(requests(&script).len(), 2);
}

#[test]
fn failure_page_with_code_is_not_followed() {
    let failure = "FA_NEED_VERIFY_CODE <script>location.replace('/coremail/XT/index.jsp?sid=secret-session');</script>";
    let (s, script) = session(vec![ok(SIMPLE_FORM), ok(failure)]);
    assert_eq!(s.login("uid", "pw").map_err(|e| e.code), Err(ErrorCode::AuthChallenge));
    assert_eq!(requests(&script).len(), 2);
}

#[test]
fn rpc_keeps_envelope_and_maps_refusals() {
    let (s, script) = signed_in(vec![
        ok(r#"{"code":"S_OK","var":[1],"extra":true}"#),
        ok(r#"{"code":"SECRET_sid_123","var":"test-secret"}"#),
        ok(r#"{"code":"FA_OVERFLOW"}"#),
        ok(r#"{"code":"FA_INVALID_SESSION"}"#),
        ok(r#"{"code":"FA_NEED_BIND_DEVICE"}"#),
        ok(r#"[1]"#),
    ]);
    assert_eq!(s.call(Func::GetAllFolders, &json!({})).ok(), Some(json!({"code":"S_OK","var":[1],"extra":true})));
    let req = &requests(&script)[0];
    assert_eq!(req.url, "https://newmail.inspur.com/coremail/s/json?sid=test&func=mbox%3AgetAllFolders");
    assert!(req.headers.iter().any(|(k, v)| k == "Content-Type" && v == "text/x-json; tz=\"Asia/Riyadh\""));
    assert_eq!(s.call(Func::GetAllFolders, &json!({})).map_err(|e| e.code), Err(ErrorCode::RpcRejected));
    assert_eq!(s.call_outcome(Func::GetAllFolders, &json!({})).ok(), Some(Outcome::Refused("FA_OVERFLOW".into())));
    assert_eq!(s.call(Func::GetAllFolders, &json!({})).map_err(|e| e.code), Err(ErrorCode::SessionExpired));
    assert_eq!(s.call(Func::GetAllFolders, &json!({})).map_err(|e| e.code), Err(ErrorCode::AuthChallenge));
    assert_eq!(s.call(Func::GetAllFolders, &json!({})).map_err(|e| e.code), Err(ErrorCode::InvalidResponse));
}

#[test]
fn compose_alias_uses_the_evidenced_jsp_route() {
    let (s, script) = signed_in(vec![ok(r#"{"code":"S_OK","var":"draft-1"}"#)]);
    let v = s.call(Func::ComposeJsp, &json!({"action":"continue"})).unwrap_or_default();
    assert_eq!(v["var"], "draft-1");
    assert_eq!(
        requests(&script)[0].url,
        "https://newmail.inspur.com/coremail/common/mbox/compose.jsp?sid=test&isUserConfirmed=true"
    );
}

#[test]
fn raw_message_rejects_json_error_and_html_login() {
    let (s, script) = signed_in(vec![
        ok(r#"{"code":"FA_INVALID_SESSION","var":"secret"}"#),
        ok("<!DOCTYPE html><html>login</html>"),
        ok("just text without header"),
        ok("From: self@example.test\r\nSubject: test\r\n\r\nbody"),
    ]);
    assert_eq!(s.get_message("1", "").map_err(|e| e.code), Err(ErrorCode::SessionExpired));
    for _ in 0..2 {
        assert_eq!(s.get_message("1", "").map_err(|e| e.code), Err(ErrorCode::MessageUnavailable));
    }
    assert!(s.get_message("1", "@shared").unwrap_or_default().starts_with(b"From:"));
    assert!(requests(&script)[3].url.ends_with("func=mbox%3AgetMessageData&mid=1&mode=text&mboxa=%40shared"));
}

#[test]
fn failures_are_fixed_codes() {
    let (s, _) = session(vec![Err(Failure::Network)]);
    assert_eq!(s.login("uid", "secret").map_err(|e| e.code), Err(ErrorCode::NetworkError));
    let (s, _) = session(vec![Err(Failure::Tls)]);
    assert_eq!(s.login("uid", "secret").map_err(|e| e.code), Err(ErrorCode::TlsError));
    let (s, _) = signed_in(vec![
        Ok(Response { status: 403, ..Response::default() }),
        Ok(Response { status: 500, ..Response::default() }),
    ]);
    assert_eq!(s.call(Func::ListMessages, &json!({})).map_err(|e| e.code), Err(ErrorCode::SessionExpired));
    assert_eq!(s.call(Func::ListMessages, &json!({})).map_err(|e| e.code), Err(ErrorCode::NetworkError));
}

#[test]
fn a_saved_session_is_continued_without_signing_in() {
    let page = include_str!("fixtures/public-login-form.html");
    let (s, _) = session(vec![ok(page), redirect("main.jsp?sid=own-test-session"), ok("ok")]);
    assert!(s.export().is_none(), "nothing to keep before signing in");
    s.login("uid", "secret").unwrap_or_else(|e| panic!("{e}"));
    let saved = s.export().unwrap_or_default();
    assert!(!saved.to_string().contains("secret"));
    let (next, script) = session(vec![ok(r#"{"code":"S_OK"}"#)]);
    assert!(next.restore(&saved));
    assert!(next.call(Func::GetAllFolders, &json!({})).is_ok());
    let reqs = requests(&script);
    assert!(reqs.len() == 1 && reqs[0].url.contains("sid=own-test-session"));
    for bad in [
        json!({}),
        json!({"sid": "a b", "cookies": []}),
        json!({"sid": "x"}),
        json!({"sid": "x", "cookies": [{"name": "a", "value": "1\r\nX: y", "path": "/"}]}),
    ] {
        assert!(!session(vec![]).0.restore(&bad), "{bad}");
    }
}

#[test]
fn signed_out_calls_never_reach_the_network() {
    let (s, script) = session(vec![]);
    assert_eq!(s.call(Func::GetAllFolders, &json!({})).map_err(|e| e.code), Err(ErrorCode::NotAuthenticated));
    assert!(requests(&script).is_empty());
}

#[test]
fn post_redirect_307_is_not_resent() {
    let (s, script) = signed_in(vec![Ok(Response {
        status: 307,
        headers: vec![("Location".into(), "/coremail/other".into())],
        body: vec![],
    })]);
    assert_eq!(s.call(Func::Compose, &json!({})).map_err(|e| e.code), Err(ErrorCode::NetworkError));
    assert_eq!(requests(&script).len(), 1);
}

#[test]
fn clearing_cookie_on_other_path_keeps_session_cookie() {
    let with = |body: &str, cookie: &str| {
        Ok(Response {
            status: 200,
            headers: vec![("Set-Cookie".into(), cookie.into())],
            body: body.as_bytes().to_vec(),
        })
    };
    let (s, script) = session(vec![
        with(SIMPLE_FORM, "Coremail.sid=real; Path=/coremail"),
        with("<html></html>", "Coremail.sid=; Path=/; Expires=Thu, 01-Jan-1970 00:00:00 GMT"),
        ok("{\"code\":\"S_OK\",\"var\":[]}"),
    ]);
    s.login("uid", "pw").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.sid().as_deref(), Some("real"));
    let _ = s.call(Func::GetAllFolders, &json!({}));
    let last = requests(&script).pop().unwrap_or_else(|| panic!("request"));
    let cookie = last.headers.iter().find(|(k, _)| k == "Cookie").map(|(_, v)| v.as_str());
    assert_eq!(cookie, Some("Coremail.sid=real"));
}

#[test]
fn deleted_cookie_is_not_a_session() {
    let with = |body: &str, cookie: &str| {
        Ok(Response {
            status: 200,
            headers: vec![("Set-Cookie".into(), cookie.into())],
            body: body.as_bytes().to_vec(),
        })
    };
    let (s, _) = session(vec![
        ok(SIMPLE_FORM),
        with("<html></html>", "Coremail.sid=deleted; Expires=Thu, 01-Jan-1970 00:00:00 GMT"),
    ]);
    assert_eq!(s.login("uid", "pw").map_err(|e| e.code), Err(ErrorCode::AuthChallenge));
    assert_eq!(s.cookie_header(), "");
}

#[test]
fn fragment_is_not_sent_and_get_has_no_content_type() {
    let (s, script) = session(vec![
        Ok(Response { status: 302, headers: vec![("Location".into(), "/coremail/#top".into())], body: vec![] }),
        ok(SIMPLE_FORM),
        redirect("/coremail/XT/index.jsp?sid=abc#inbox"),
        ok("<html></html>"),
    ]);
    s.login("uid", "pw").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.sid().as_deref(), Some("abc"));
    assert!(requests(&script).iter().all(|r| !r.url.contains('#')));
}
