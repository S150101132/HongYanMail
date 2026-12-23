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
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, MutexGuard};
use url::Url;

/// 响应正文上限。
pub const MAX_RESPONSE: u64 = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
/// [`Session::post`] 可用的 JSP 端点（原系统实测过的全部）。
const JSP_ENDPOINTS: &[&str] = &["XT/jsp/compose.jsp", "XT/jsp/mail.jsp", "XT/jsp/upload.jsp", "XT/jsp/mformdata.jsp"];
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
    cookies: Vec<Cookie>,
}

/// 一个 Coremail 会话。可在多个线程间共享。
pub struct Session {
    base: Url,
    origin: Origin,
    client: Arc<dyn Client>,
    state: Arc<Mutex<State>>,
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
        Ok(Self { base, origin, client, state: Arc::new(Mutex::new(State::default())) })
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

    /// 会话的记录（sid 和 Cookie），下次启动接着用；调用方必须加密保存。没登录时 None。
    pub fn export(&self) -> Option<Value> {
        let s = self.state();
        let cookies: Vec<Value> =
            s.cookies.iter().map(|c| json!({"name": c.name, "value": c.value, "path": c.path})).collect();
        Some(json!({"sid": s.sid.as_ref()?, "cookies": cookies}))
    }

    /// 接着用保存的会话；记录不完整时 false。会话是否还有效要等第一次请求才知道。
    pub fn restore(&self, saved: &Value) -> bool {
        let clean =
            |v: &Value| v.as_str().filter(|t| !t.contains(|c: char| c.is_control() || c == ';')).map(str::to_owned);
        let Some(sid) = saved["sid"].as_str().filter(|s| usable_sid(s)) else { return false };
        let cookies: Option<Vec<Cookie>> = saved["cookies"].as_array().and_then(|list| {
            list.iter()
                .map(|c| {
                    Some(Cookie {
                        name: clean(&c["name"])?,
                        value: clean(&c["value"])?,
                        path: clean(&c["path"])?,
                        expired: false,
                    })
                })
                .collect()
        });
        let Some(cookies) = cookies else { return false };
        *self.state() = State { sid: Some(sid.to_owned()), cookies };
        true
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
        let result = self.try_login(uid, password);
        if result.is_err() {
            // 中途失败时不留下半截登录的 Cookie。
            self.close();
        }
        result
    }

    fn try_login(&self, uid: &str, password: &str) -> AppResult<()> {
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
                let state = self.state();
                let path = final_url.path();
                state
                    .cookies
                    .iter()
                    .find(|c| c.name == "Coremail.sid" && !c.value.is_empty() && c.matches(path))
                    .map(|c| c.value.clone())
            });
        match sid {
            Some(sid) if usable_sid(&sid) => {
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
            if url.path() == entry.path() && url.query_pairs().filter(|(k, v)| k == "sid" && !v.is_empty()).count() == 1
            {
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
    /// 只接受 [`JSP_ENDPOINTS`] 里实测过的端点，保持“只能调用列出的接口”这条保证。
    pub(crate) fn post(
        &self,
        path: &str,
        query: &[(&str, &str)],
        content_type: &str,
        body: Vec<u8>,
    ) -> AppResult<Value> {
        match self.post_outcome(path, query, content_type, body)? {
            Outcome::Ok(v) => Ok(v),
            Outcome::Refused(_) => Err(ErrorCode::RpcRejected.into()),
        }
    }

    pub(crate) fn post_outcome(
        &self,
        path: &str,
        query: &[(&str, &str)],
        content_type: &str,
        body: Vec<u8>,
    ) -> AppResult<Outcome> {
        if !JSP_ENDPOINTS.contains(&path) || query.iter().any(|(k, _)| *k == "sid") {
            return Err(ErrorCode::InvalidRequest.into());
        }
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
        if expired(&raw) {
            return Err(ErrorCode::SessionExpired.into());
        }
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
        if expired(&raw) {
            return Err(ErrorCode::SessionExpired.into());
        }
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
        self.cookies_for(self.base.path())
    }

    fn cookies_for(&self, path: &str) -> String {
        cookie_header_for(&self.state(), path)
    }

    /// webmail 首页（推送设置在这里），最多 4 MiB。
    pub(crate) fn landing_page(&self) -> AppResult<String> {
        let sid = self.require_sid()?;
        let mut url = self.join("XT/index.jsp")?;
        url.query_pairs_mut().append_pair("sid", &sid);
        let (raw, _) = self.fetch(Method::Get, url, vec![], Vec::new())?;
        Ok(String::from_utf8_lossy(&raw[..raw.len().min(4 << 20)]).into_owned())
    }

    /// 推送握手用的 sid 和 Cookie 头：发往 `/socket.io/` 的 Cookie，没有 `Coremail.sid` 时补上
    /// （Cookie 被限定在 /coremail 下，2026-10-17 实测握手靠它认证）。
    pub(crate) fn push_cookie(&self) -> Option<(String, String)> {
        let state = self.state();
        let sid = state.sid.clone()?;
        let mut cookie = cookie_header_for(&state, "/socket.io/1/");
        if !cookie.split("; ").any(|c| c.starts_with("Coremail.sid=")) {
            if !cookie.is_empty() {
                cookie.push_str("; ");
            }
            cookie.push_str(&format!("Coremail.sid={sid}"));
        }
        Some((sid, cookie))
    }

    /// 一个判断“仍是 `sid` 这次登录”的函数（推送线程用来发现会话被替换）。
    pub(crate) fn still_signed_in_as(&self, sid: String) -> std::sync::Arc<dyn Fn() -> bool + Send + Sync> {
        let state = self.state.clone();
        Arc::new(move || {
            state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).sid.as_deref() == Some(sid.as_str())
        })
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
            // 片段不发给服务器（与 urllib 一致；http::Uri 也不接受 `#`）。
            url.set_fragment(None);
            if origin_of(&url)? != self.origin {
                return Err(ErrorCode::UnsafeOrigin.into());
            }
            let mut all = headers.clone();
            if method == Method::Get {
                all.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Type"));
            }
            let cookie = self.cookies_for(url.path());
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
            self.store_cookies(&response, &url);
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

    fn store_cookies(&self, response: &Response, url: &Url) {
        let mut state = self.state();
        for header in response.headers_named("Set-Cookie") {
            let Some(cookie) = Cookie::parse(header, url, chrono::Utc::now()) else { continue };
            state.cookies.retain(|c| !(c.name == cookie.name && c.path == cookie.path));
            if !cookie.expired {
                state.cookies.push(cookie);
            }
        }
    }
}

/// 一个 Cookie（只存同源的；按 名称+路径 区分，与 urllib 的 CookieJar 一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cookie {
    name: String,
    value: String,
    path: String,
    expired: bool,
}

impl Cookie {
    /// 解析 `Set-Cookie`。`Domain` 与请求主机不符的丢弃；`Max-Age`（整数，≤0 过期）优先于 `Expires`。
    fn parse(header: &str, url: &Url, now: chrono::DateTime<chrono::Utc>) -> Option<Self> {
        let mut parts = header.split(';');
        let (name, value) = parts.next()?.split_once('=')?;
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let (mut path, mut max_age, mut expires) = (None, None, None);
        for attr in parts {
            let (k, v) = attr.split_once('=').unwrap_or((attr, ""));
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "path" if v.starts_with('/') => path = Some(v.to_owned()),
                "max-age" => max_age = Some(v.parse::<i64>().unwrap_or(0)),
                "expires" => expires = parse_cookie_date(v),
                "domain" => {
                    let domain = v.trim_start_matches('.').to_ascii_lowercase();
                    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
                    if host != domain && !host.ends_with(&format!(".{domain}")) {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let expired = match (max_age, expires) {
            (Some(age), _) => age <= 0,
            (None, Some(at)) => at <= now,
            (None, None) => false,
        };
        let path = path.unwrap_or_else(|| default_cookie_path(url.path()));
        Some(Self { name: name.to_owned(), value: value.trim().to_owned(), path, expired })
    }

    /// RFC 6265 path-match。
    fn matches(&self, request_path: &str) -> bool {
        request_path == self.path
            || (request_path.starts_with(&self.path)
                && (self.path.ends_with('/') || request_path[self.path.len()..].starts_with('/')))
    }
}

/// RFC 6265 默认路径：请求路径去掉最后一段。
fn default_cookie_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => path[..i].to_owned(),
    }
}

/// `Expires` 的常见写法（RFC 1123、带连字符的 Netscape 格式）。认不出的当作没有。
fn parse_cookie_date(v: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let v = v.trim().trim_end_matches(" GMT").trim_end_matches(" UTC");
    let rest = v.split_once(", ").map_or(v, |(_, r)| r);
    ["%d %b %Y %H:%M:%S", "%d-%b-%Y %H:%M:%S", "%d-%b-%y %H:%M:%S"]
        .iter()
        .find_map(|f| chrono::NaiveDateTime::parse_from_str(rest, f).ok())
        .map(|d| d.and_utc())
}

fn cookie_header_for(state: &State, path: &str) -> String {
    let mut matching: Vec<&Cookie> = state.cookies.iter().filter(|c| c.matches(path)).collect();
    // 路径更长的在前（RFC 6265 §5.4）。
    matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
    matching.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; ")
}

fn trim_start(raw: &[u8]) -> &[u8] {
    let start = raw.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(raw.len());
    &raw[start..]
}

fn usable_sid(sid: &str) -> bool {
    !sid.is_empty() && sid.len() <= 512 && !sid.contains(|c: char| c.is_whitespace() || "<>\"'".contains(c))
}

/// 下载接口在会话失效时也答 JSON：认出来才会重新登录，否则打开邮件只会说读不到。
fn expired(raw: &[u8]) -> bool {
    raw.len() < 4096
        && trim_start(raw).starts_with(b"{")
        && decode_response(raw).is_err_and(|e| e.code == ErrorCode::SessionExpired)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> chrono::DateTime<chrono::Utc> {
        parse_cookie_date(s).unwrap_or_else(|| panic!("date {s}"))
    }

    fn parse(header: &str) -> Option<Cookie> {
        let url = Url::parse("https://mail.example.com/coremail/index.jsp").unwrap_or_else(|e| panic!("{e}"));
        Cookie::parse(header, &url, at("Mon, 15 Dec 2026 12:00:00 GMT"))
    }

    #[test]
    fn expiry_by_max_age_and_expires() {
        let alive = |h: &str| parse(h).is_some_and(|c| !c.expired);
        assert!(alive("Coremail.sid=abc; Path=/coremail"));
        assert!(alive("a=1; Max-Age=086400"));
        assert!(!alive("a=1; Max-Age=0"));
        assert!(!alive("a=1; Max-Age=-1"));
        assert!(!alive("Coremail.sid=deleted; Expires=Thu, 01-Jan-1970 00:00:00 GMT"));
        assert!(!alive("a=1; expires=Thu, 01 Jan 1970 00:00:00 GMT"));
        assert!(alive("a=1; Expires=Fri, 01 Jan 2100 00:00:00 GMT"));
        assert!(alive("a=1; Max-Age=60; Expires=Thu, 01-Jan-1970 00:00:00 GMT"), "Max-Age 优先");
        assert!(parse("a=1; Domain=other.com").is_none());
        assert!(parse("a=1; Domain=.example.com").is_some());
    }

    #[test]
    fn path_scoping() {
        let c = parse("a=1").unwrap_or_else(|| panic!("cookie"));
        assert_eq!(c.path, "/coremail");
        assert!(c.matches("/coremail") && c.matches("/coremail/XT/index.jsp"));
        assert!(!c.matches("/coremailx") && !c.matches("/"));
        let root = parse("a=1; Path=/").unwrap_or_else(|| panic!("cookie"));
        assert!(root.matches("/anything"));
    }
}
