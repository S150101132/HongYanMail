//! 测试用脚本化 HTTP 客户端。
#![allow(dead_code)]

use hy_protocol::http::{Client, Failure, Request, Response};
use hy_protocol::{Coremail, Session};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const BASE: &str = "https://newmail.inspur.com/coremail/";

#[derive(Default)]
pub struct Script {
    pub responses: Mutex<VecDeque<Result<Response, Failure>>>,
    pub requests: Mutex<Vec<Request>>,
}

impl Client for Script {
    fn send(&self, request: &Request, _limit: u64) -> Result<Response, Failure> {
        self.requests.lock().unwrap_or_else(|e| e.into_inner()).push(request.clone());
        self.responses.lock().unwrap_or_else(|e| e.into_inner()).pop_front().unwrap_or(Err(Failure::Network))
    }
}

pub fn ok(body: &str) -> Result<Response, Failure> {
    Ok(Response { status: 200, headers: vec![], body: body.as_bytes().to_vec() })
}

pub fn redirect(to: &str) -> Result<Response, Failure> {
    Ok(Response { status: 302, headers: vec![("Location".into(), to.into())], body: vec![] })
}

pub fn session(responses: Vec<Result<Response, Failure>>) -> (Session, Arc<Script>) {
    let script = Arc::new(Script { responses: Mutex::new(responses.into()), ..Script::default() });
    let s = Session::new(BASE, script.clone()).unwrap_or_else(|e| panic!("{e}"));
    (s, script)
}

pub fn requests(script: &Script) -> Vec<Request> {
    script.requests.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn form(request: &Request) -> Vec<(String, String)> {
    url::form_urlencoded::parse(&request.body).into_owned().collect()
}

pub const SIMPLE_FORM: &str =
    r#"<form class="j-login-form" action="index.jsp"><input name="password" type="password"></form>"#;

/// 已登录（sid=test）的会话；登录请求不计入。
pub fn signed_in(responses: Vec<Result<Response, Failure>>) -> (Session, Arc<Script>) {
    let mut all = vec![ok(SIMPLE_FORM), ok("X.s = 'test';")];
    all.extend(responses);
    let (s, script) = session(all);
    s.login("uid", "pw").unwrap_or_else(|e| panic!("{e}"));
    script.requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
    (s, script)
}

/// 已登录的类型化客户端（登录和首次文件夹列表不计入请求）。
pub fn client(responses: Vec<Result<Response, Failure>>) -> (Coremail, std::sync::Arc<Script>) {
    let folders = ok(r#"{"code":"S_OK","var":[{"id":1,"name":"收件箱","flags":{"system":true}}]}"#);
    let mut all = vec![ok(SIMPLE_FORM), ok("X.s = 'test';"), folders];
    all.extend(responses);
    let script = std::sync::Arc::new(Script { responses: std::sync::Mutex::new(all.into()), ..Script::default() });
    let c = Coremail::login(BASE, "uid", "pw", script.clone()).unwrap_or_else(|e| panic!("{e}"));
    script.requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
    (c, script)
}

pub fn body(script: &Script, i: usize) -> Value {
    serde_json::from_slice(&requests(script)[i].body).unwrap_or_default()
}
