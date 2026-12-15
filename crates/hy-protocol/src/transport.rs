//! Coremail 传输：唯一的 HTTPS 会话实现（原 `probe/coremail_transport.py` + `DesktopSession` 覆写，二合一）。
//!
//! 保证：
//! - 只与创建时的来源（https、同一主机、同一端口）通信；每一跳重定向先检查同源再跟随，
//!   登录表单、页面跳转、推送主机同理（`UNSAFE_ORIGIN`）。
//! - 只能调用 [`Func`] 列出的服务器接口；破坏性接口不在列表里就不可能被调用。
//! - 失败只以固定错误码返回，不带 URL（含 sid）、响应或异常文字。
//! - 发送类请求（POST）从不重发：传输层不重试，HTTP 客户端也不对 POST 重试。

use crate::ext_json;
use crate::http::{Client, Failure, Method, Request, Response};
use crate::login_page;
use hy_core::{AppError, AppResult, ErrorCode};
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard};
use url::Url;

/// 响应正文上限。
pub const MAX_RESPONSE: u64 = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
/// 每个 JSON-RPC 请求在 tz 头里声明的时区，也是存储时区（`mail_time`）。
const RPC_CONTENT_TYPE: &str = "text/x-json; tz=\"Asia/Riyadh\"";

macro_rules! funcs {
    ($($v:ident = $s:literal,)*) => {
        /// 允许调用的服务器接口。新增接口前先只读探测并把结构存到 analysis/（项目规则）。
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Func { $($v,)* }
        impl Func {
            pub const fn as_str(self) -> &'static str { match self { $(Func::$v => $s,)* } }
        }
    };
}

funcs! {
    GetAllFolders = "mbox:getAllFolders",
    ListMessages = "mbox:listMessages",
    ReadMessage = "mbox:readMessage",
    GetMessageData = "mbox:getMessageData",
    GetMessageInfos = "mbox:getMessageInfos",
    UpdateMessageInfos = "mbox:updateMessageInfos",
    Compose = "mbox:compose",
    ComposeJsp = "%mbox/compose",
    GetComposeData = "mbox:getComposeData",
    RecallMessage = "mbox:recallMessage2",
    CancelDeliver = "mbox:cancelDeliver",
    ListSharedMailboxes = "mbox:listSharedAccessMbox",
    ListTags = "mbox:listTags",
    ManageTags = "mbox:manageTags",
    UpdateMessageTags = "mbox:updateMessageTags",
    CreateFolders = "mbox:createUserFolders",
    UpdateFolders = "mbox:updateFolders",
    DeleteFolders = "mbox:deleteFolders",
    EmptyFolder = "mbox:emptyFolder",
    DeleteMessages = "mbox:deleteMessages",
    UploadPrepare = "upload:prepare",
    GetAttrs = "user:getAttrs",
    SetAttrs = "user:setAttrs",
    ListDeliveryHistory = "user:listDeliveryHistory",
    GetMailRules = "user:getMailRules",
    AddMailRules = "user:addMailRules",
    UpdateMailRules = "user:updateMailRules",
    RemoveMailRules = "user:removeMailRules",
    AdjustMailRuleOrder = "user:adjustMailRuleOrder",
    OabAutoMatch = "oab:autoMatch",
    OabDirectories = "oab:getDirectories",
    OabList = "oab:listEx",
    OabGet = "oab:get",
    OabHeadImage = "oab:getHeadImageData",
    PabSearch = "pab:searchContacts",
    CertListPublicKey = "cert:listPublicKey",
    CertGet = "cert:get",
    CalendarRespond = "cal:respond",
}

/// 服务器明确拒绝时带回的 `FA_…` / `FS_…` 代码（只有符合格式的代码才会带回）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok(Value),
    Refused(String),
}

/// 来源：(主机, 端口)；方案固定为 https。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    host: String,
    port: u16,
}

fn origin_of(url: &Url) -> AppResult<Origin> {
    let unsafe_origin = || AppError::new(ErrorCode::UnsafeOrigin);
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(unsafe_origin());
    }
    let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(unsafe_origin)?;
    Ok(Origin { host: host.to_ascii_lowercase(), port: url.port().unwrap_or(443) })
}

#[derive(Debug, Default)]
struct State {
    sid: Option<String>,
    cookies: Vec<(String, String)>,
}

/// 一个 Coremail 会话。可在多个线程间共享。
pub struct Session {
    base: Url,
    origin: Origin,
    client: Arc<dyn Client>,
    state: Mutex<State>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 不输出 sid 和 Cookie。
        f.debug_struct("Session").field("host", &self.origin.host).finish_non_exhaustive()
    }
}

/// 登录时声明的设备（部署上验证过的值；更换可能触发设备绑定）。
const DEVICE: &str = r#"{"uuid":"CoremailCompatibilityProbe/Windows","imie":"CoremailCompatibilityProbe/Windows","friendlyName":"CoremailCompatibilityProbe","model":"CoremailCompatibilityProbe","os":"Windows","osLanguage":"zh-CN","deviceType":"Webmail"}"#;

impl Session {
    /// `base_url` 例如 `https://newmail.inspur.com/coremail/`。
    pub fn new(base_url: &str, client: Arc<dyn Client>) -> AppResult<Self> {
        let mut base = Url::parse(base_url.trim()).map_err(|_| AppError::new(ErrorCode::UnsafeOrigin))?;
        let origin = origin_of(&base)?;
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        base.set_query(None);
        base.set_fragment(None);
        Ok(Self { base, origin, client, state: Mutex::new(State::default()) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn is_signed_in(&self) -> bool {
        self.state().sid.is_some()
    }

    /// 当前会话 id（推送通道用来判断会话是否已更换）。
    pub fn sid(&self) -> Option<String> {
        self.state().sid.clone()
    }

    /// 结束会话：丢弃 sid 和全部 Cookie。
    pub fn close(&self) {
        let mut s = self.state();
        s.sid = None;
        s.cookies.clear();
    }

    fn join(&self, path: &str) -> AppResult<Url> {
        self.base.join(path).map_err(|_| AppError::new(ErrorCode::UnsafeOrigin))
    }

    fn require_sid(&self) -> AppResult<String> {
        self.sid().ok_or_else(|| AppError::new(ErrorCode::NotAuthenticated))
    }

    /// 以用户名和密码登录。密码只出现在发往同源登录表单的请求体里。
    pub fn login(&self, uid: &str, password: &str) -> AppResult<()> {
        self.close();
        let (raw, url) = self.fetch(Method::Get, self.base.clone(), vec![], Vec::new())?;
        let page = String::from_utf8_lossy(&raw);
        let form = login_page::login_form(&page).ok_or_else(|| AppError::new(ErrorCode::UnsupportedLogin))?;
        let target =
            url.join(form.action.as_deref().unwrap_or("")).map_err(|_| AppError::new(ErrorCode::UnsafeOrigin))?;
        if origin_of(&target)? != self.origin {
            return Err(ErrorCode::UnsafeOrigin.into());
        }
        if !form.has_password || form.fake_password {
            return Err(ErrorCode::UnsupportedLogin.into());
        }
        let mut fields = form.fields;
        let set = |fields: &mut Vec<(String, String)>, k: &str, v: &str| match fields.iter_mut().find(|(n, _)| n == k) {
            Some(slot) => slot.1 = v.to_owned(),
            None => fields.push((k.to_owned(), v.to_owned())),
        };
        set(&mut fields, "uid", uid.trim());
        set(&mut fields, "password", password);
        for k in ["accessToken", "timestamp", "signature", "nonce", "authorizeDevice"] {
            set(&mut fields, k, "");
        }
        set(&mut fields, "device", DEVICE);
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(&fields).finish().into_bytes();
        let headers = vec![("Content-Type".to_owned(), "application/x-www-form-urlencoded".to_owned())];
        let (raw, mut final_url) = self.fetch(Method::Post, target, headers, body)?;
        let mut page = String::from_utf8_lossy(&raw).into_owned();
        if let Some(next) = self.application_redirect(&page, &final_url)? {
            let (raw, url) = self.fetch(Method::Get, next, vec![], Vec::new())?;
            page = String::from_utf8_lossy(&raw).into_owned();
            final_url = url;
        }
        let sid = query_value(&final_url, "sid")
            .filter(|s| !s.is_empty())
            .or_else(|| login_page::embedded_sid(&page))
            .or_else(|| {
                self.state().cookies.iter().find(|(k, v)| k == "Coremail.sid" && !v.is_empty()).map(|(_, v)| v.clone())
            });
        match sid {
            Some(sid) if sid.len() <= 512 && !sid.contains(|c: char| c.is_whitespace() || "<>\"'".contains(c)) => {
                self.state().sid = Some(sid);
                Ok(())
            }
            _ => {
                self.close();
                Err(ErrorCode::AuthChallenge.into())
            }
        }
    }

    /// 登录后页面里唯一一个指向 `XT/index.jsp?sid=…` 的字面跳转；页面仍是登录表单或带失败代码时没有。
    fn application_redirect(&self, page: &str, final_url: &Url) -> AppResult<Option<Url>> {
        let parsed = login_page::scan(page);
        if parsed.action.is_some() || login_page::has_failure_code(page) {
            return Ok(None);
        }
        let entry = self.join("XT/index.jsp")?;
        let mut found = Vec::new();
        for target in login_page::literal_redirects(&parsed) {
            let url = final_url.join(&target).map_err(|_| AppError::new(ErrorCode::UnsafeOrigin))?;
            if origin_of(&url)? != self.origin {
                return Err(ErrorCode::UnsafeOrigin.into());
            }
            if url.path() == entry.path() && url.query_pairs().filter(|(k, _)| k == "sid").count() == 1 {
                found.push(url);
            }
        }
        Ok(if found.len() == 1 { found.pop() } else { None })
    }

    fn rpc_url(&self, func: Func, params: &[(&str, &str)]) -> AppResult<Url> {
        let sid = self.require_sid()?;
        if func == Func::ComposeJsp {
            let mut url = self.join("common/mbox/compose.jsp")?;
            url.query_pairs_mut().append_pair("sid", &sid).append_pair("isUserConfirmed", "true");
            return Ok(url);
        }
        let mut url = self.join("s/json")?;
        url.query_pairs_mut().append_pair("sid", &sid).append_pair("func", func.as_str()).extend_pairs(params);
        Ok(url)
    }

    /// 调用一个 JSON-RPC 接口；成功返回完整响应（含 `code`、`var` 等）。
    pub fn call(&self, func: Func, payload: &Value) -> AppResult<Value> {
        match self.call_outcome(func, payload)? {
            Outcome::Ok(v) => Ok(v),
            Outcome::Refused(_) => Err(ErrorCode::RpcRejected.into()),
        }
    }

    /// 同 [`call`](Self::call)，但服务器的明确拒绝以 `FA_…` 代码返回，而不是 `RPC_REJECTED`。
    pub fn call_outcome(&self, func: Func, payload: &Value) -> AppResult<Outcome> {
        let url = self.rpc_url(func, &[])?;
        let body = serde_json::to_vec(payload).map_err(|_| AppError::new(ErrorCode::InvalidRequest))?;
        let headers = vec![
            ("Accept".to_owned(), "text/x-json".to_owned()),
            ("Content-Type".to_owned(), RPC_CONTENT_TYPE.to_owned()),
        ];
        let (raw, _) = self.fetch(Method::Post, url, headers, body)?;
        decode_response(&raw)
    }

    /// 向 `path`（相对服务器根目录，如 `XT/jsp/compose.jsp`）POST 并按 RPC 响应解码。
    /// 查询参数自动以 `sid` 开头。
    pub fn post(&self, path: &str, query: &[(&str, &str)], content_type: &str, body: Vec<u8>) -> AppResult<Value> {
        match self.post_outcome(path, query, content_type, body)? {
            Outcome::Ok(v) => Ok(v),
            Outcome::Refused(_) => Err(ErrorCode::RpcRejected.into()),
        }
    }

    pub fn post_outcome(
        &self,
        path: &str,
        query: &[(&str, &str)],
        content_type: &str,
        body: Vec<u8>,
    ) -> AppResult<Outcome> {
        let sid = self.require_sid()?;
        let mut url = self.join(path)?;
        {
            let mut q = url.query_pairs_mut();
            // 原系统各端点的查询参数顺序：func 在 sid 前（XT/jsp/*）或 sid 在前；服务器不依赖顺序。
            q.extend_pairs(query.iter().filter(|(k, _)| *k == "func"));
            q.append_pair("sid", &sid);
            q.extend_pairs(query.iter().filter(|(k, _)| *k != "func"));
        }
        let headers =
            vec![("Content-Type".to_owned(), content_type.to_owned()), ("Accept".to_owned(), "text/x-json".to_owned())];
        let (raw, _) = self.fetch(Method::Post, url, headers, body)?;
        decode_response(&raw)
    }

    /// 整封原始邮件（`mbox:getMessageData mode=text`）；服务器答 JSON/HTML 或没有信头时为 `MESSAGE_UNAVAILABLE`。
    pub fn get_message(&self, mid: &str, mboxa: &str) -> AppResult<Vec<u8>> {
        let mut params = vec![("mid", mid), ("mode", "text")];
        if !mboxa.is_empty() {
            params.push(("mboxa", mboxa));
        }
        let url = self.rpc_url(Func::GetMessageData, &params)?;
        let (raw, _) = self.fetch(Method::Get, url, vec![], Vec::new())?;
        let stripped = trim_start(&raw);
        let unavailable = || AppError::new(ErrorCode::MessageUnavailable);
        if stripped.is_empty() || matches!(stripped[0], b'{' | b'[' | b'<') {
            return Err(unavailable());
        }
        let first_line = stripped.split(|b| *b == b'\n' || *b == b'\r').next().unwrap_or_default();
        if !first_line.contains(&b':') {
            return Err(unavailable());
        }
        Ok(raw)
    }

    /// 邮件的一个已解码部分（`mbox:getMessageData {mid, part}`）；拒绝时服务器答 JSON `{"code":…}`。
    pub fn get_part(&self, mid: &str, part: &str, mboxa: &str) -> AppResult<Vec<u8>> {
        let mut params = vec![("mid", mid), ("part", part)];
        if !mboxa.is_empty() {
            params.push(("mboxa", mboxa));
        }
        let url = self.rpc_url(Func::GetMessageData, &params)?;
        let (raw, _) = self.fetch(Method::Get, url, vec![], Vec::new())?;
        let head = String::from_utf8_lossy(&raw[..raw.len().min(64)]);
        static REFUSAL: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r#"^\s*\{\s*"code"\s*:"#).expect("static regex"));
        if REFUSAL.is_match(&head) {
            return Err(ErrorCode::MessageUnavailable.into());
        }
        Ok(raw)
    }

    /// 只读 GET，结果是字节而不是 JSON（例如通讯录头像）。
    pub fn get_raw(&self, func: Func, params: &[(&str, &str)]) -> AppResult<Vec<u8>> {
        let url = self.rpc_url(func, params)?;
        let headers = vec![("Accept".to_owned(), "image/*,text/x-json".to_owned())];
        Ok(self.fetch(Method::Get, url, headers, Vec::new())?.0)
    }

    /// 编辑器显示内嵌上传图片的地址（`mbox:getComposeData`）；保存/发送时服务器把它换成 cid:。
    pub fn compose_data_url(&self, compose_id: &str, attachment_id: &str) -> AppResult<String> {
        Ok(self.rpc_url(Func::GetComposeData, &[("composeId", compose_id), ("attachId", attachment_id)])?.to_string())
    }

    /// 发往同源的 Cookie 头（推送握手用）。
    pub fn cookie_header(&self) -> String {
        self.state().cookies.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
    }

    /// 服务器来源，例如 `https://newmail.inspur.com`（端口非 443 时带端口）。
    pub fn origin(&self) -> String {
        match self.origin.port {
            443 => format!("https://{}", self.origin.host),
            p => format!("https://{}:{p}", self.origin.host),
        }
    }

    /// `url` 是否与会话同源（推送主机检查用）。
    pub fn same_origin(&self, url: &str) -> bool {
        Url::parse(url).ok().and_then(|u| origin_of(&u).ok()).is_some_and(|o| o == self.origin)
    }

    /// 发请求、逐跳检查同源并跟随重定向、维护 Cookie。返回正文和最终地址。
    fn fetch(
        &self,
        method: Method,
        url: Url,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> AppResult<(Vec<u8>, Url)> {
        let (mut method, mut url, mut body) = (method, url, body);
        for _ in 0..=MAX_REDIRECTS {
            if origin_of(&url)? != self.origin {
                return Err(ErrorCode::UnsafeOrigin.into());
            }
            let mut all = headers.clone();
            if method == Method::Get {
                all.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Type"));
            }
            let cookie = self.cookie_header();
            if !cookie.is_empty() {
                all.push(("Cookie".to_owned(), cookie));
            }
            let request = Request { method, url: url.to_string(), headers: all, body: body.clone() };
            let response = self.client.send(&request, MAX_RESPONSE + 1).map_err(|f| {
                AppError::new(match f {
                    Failure::Tls => ErrorCode::TlsError,
                    Failure::TooLarge => ErrorCode::ResponseTooLarge,
                    Failure::Network => ErrorCode::NetworkError,
                })
            })?;
            self.store_cookies(&response);
            match response.status {
                301 | 302 | 303 | 307 | 308 => {
                    let location = response.header("Location").ok_or_else(|| AppError::new(ErrorCode::NetworkError))?;
                    let next = url.join(location).map_err(|_| AppError::new(ErrorCode::UnsafeOrigin))?;
                    if origin_of(&next)? != self.origin {
                        return Err(ErrorCode::UnsafeOrigin.into());
                    }
                    if method == Method::Post {
                        // 与浏览器/urllib 一致：301/302/303 改为不带正文的 GET；307/308 不重发 POST。
                        if matches!(response.status, 307 | 308) {
                            return Err(ErrorCode::NetworkError.into());
                        }
                        method = Method::Get;
                        body = Vec::new();
                    }
                    url = next;
                }
                401 | 403 => return Err(ErrorCode::SessionExpired.into()),
                s if s >= 400 => return Err(ErrorCode::NetworkError.into()),
                _ => {
                    if response.body.len() as u64 > MAX_RESPONSE {
                        return Err(ErrorCode::ResponseTooLarge.into());
                    }
                    return Ok((response.body, url));
                }
            }
        }
        Err(ErrorCode::NetworkError.into())
    }

    fn store_cookies(&self, response: &Response) {
        let mut state = self.state();
        for header in response.headers_named("Set-Cookie") {
            let mut parts = header.split(';');
            let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else { continue };
            let (name, value) = (name.trim().to_owned(), value.trim().to_owned());
            let expired = parts.any(|a| a.trim().to_ascii_lowercase().starts_with("max-age=0"));
            state.cookies.retain(|(k, _)| *k != name);
            if !expired && !name.is_empty() {
                state.cookies.push((name, value));
            }
        }
    }
}

fn trim_start(raw: &[u8]) -> &[u8] {
    let start = raw.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(raw.len());
    &raw[start..]
}

fn query_value(url: &Url, key: &str) -> Option<String> {
    url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
}

/// RPC 响应 → 结果。会话失效、需要二次验证都映射到固定代码。
pub fn decode_response(raw: &[u8]) -> AppResult<Outcome> {
    let text = std::str::from_utf8(raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw))
        .map_err(|_| AppError::new(ErrorCode::InvalidResponse))?;
    let value = ext_json::decode(text)?;
    let code = value.get("code").and_then(Value::as_str).unwrap_or_default().to_owned();
    match code.as_str() {
        "S_OK" => Ok(Outcome::Ok(value)),
        // 失效的 sid 答 FA_INVALID_SESSION（2026-11-23 实测）。
        "FA_UNAUTHORIZED" | "FA_INVALID_SESSION" => Err(ErrorCode::SessionExpired.into()),
        "FA_NEED_SECOND_AUTH" | "FA_NEED_VERIFY_CODE" | "FA_NEED_BIND_DEVICE" => Err(ErrorCode::AuthChallenge.into()),
        _ if !value.is_object() => Err(ErrorCode::InvalidResponse.into()),
        c if is_server_code(c) => Ok(Outcome::Refused(c.to_owned())),
        _ => Err(ErrorCode::RpcRejected.into()),
    }
}

fn is_server_code(c: &str) -> bool {
    let b = c.as_bytes();
    (4..=63).contains(&b.len())
        && b[0] == b'F'
        && matches!(b[1], b'A' | b'S')
        && b[2] == b'_'
        && b[3..].iter().all(|x| x.is_ascii_uppercase() || x.is_ascii_digit() || *x == b'_')
}
