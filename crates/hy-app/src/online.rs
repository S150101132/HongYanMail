//! 在线会话（原 `_online` / `_connect`）：需要服务器时才登录（快速启动先显示缓存）；会话过期时用记住的密码重登一次再试。
//! 几个线程同时发现过期时只有一个重登，其余等它并在它的会话上重试（第二次登录会顶掉第一次）。

use hy_core::attachment::DraftAttachment;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::MessageSummary;
use hy_core::model::{Folder, MessagePage};
use hy_core::search::SearchFilters;
use hy_mail::MailServer;
use hy_mail::contacts::DirectoryServer;
use hy_mail::rules::RuleServer;
use hy_mail::send::ComposeServer;
use hy_mail::sending::SentServer;
use hy_protocol::client::{Coremail, Mailbox, SearchResult, SenderLists, SharedMailbox};
use hy_protocol::compose::{ComposeAction, ReplyKind};
use hy_protocol::delivery::InviteAnswer;
use hy_protocol::delivery::{DeliveryRecord, RecallResult};
use hy_protocol::directory::{Candidate, Department, Person, PersonDetails};
use hy_protocol::push::{Credentials, Environment, PushClient, PushError, PushState};
use hy_protocol::settings::AutoReply;
use hy_protocol::settings::{Tag, TagOp};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// 用户选择保持登录时才在内存里留密码。
#[derive(Clone)]
pub struct Login {
    pub server: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login").field("server", &self.server).finish_non_exhaustive()
    }
}

/// 建立一个已登录的服务器连接（测试换成假服务器）。
pub type Connector = Box<dyn Fn(&Login) -> AppResult<Arc<dyn Server>> + Send + Sync>;

/// 邮件用例的服务器操作，加上账号信息。
pub trait Server: MailServer + ComposeServer + SentServer + DirectoryServer + RuleServer {
    fn identities(&self) -> AppResult<Vec<String>>;
    fn display_name(&self) -> AppResult<String>;
    fn close(&self);
    /// 实时推送要用的；没有推送的服务器是 None。
    fn push_credentials(&self) -> AppResult<Option<Credentials>> {
        Ok(None)
    }
}

impl Server for Coremail {
    fn identities(&self) -> AppResult<Vec<String>> {
        self.account_identities()
    }
    fn display_name(&self) -> AppResult<String> {
        Coremail::display_name(self)
    }
    fn close(&self) {
        Coremail::close(self);
    }
    fn push_credentials(&self) -> AppResult<Option<Credentials>> {
        Coremail::push_credentials(self)
    }
}

/// 真实连接：同源 HTTPS，30 秒超时（与原客户端相同）。
pub fn coremail() -> Connector {
    Box::new(|login: &Login| {
        let http = Arc::new(hy_protocol::http::UreqClient::new(TIMEOUT));
        let server: Arc<dyn Server> = Arc::new(Coremail::login(&login.server, &login.username, &login.password, http)?);
        Ok(server)
    })
}

#[derive(Default)]
struct State {
    server: Option<Arc<dyn Server>>,
    login: Option<Login>,
    /// 每次登录加一：重试的线程只有在没人登录过时才登录。
    generation: u64,
}

pub struct Online {
    connect: Connector,
    state: Mutex<State>,
    /// 一次只有一个登录在进行。
    connecting: Mutex<()>,
}

impl std::fmt::Debug for Online {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Online").finish_non_exhaustive()
    }
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) const REAUTH: [ErrorCode; 2] = [ErrorCode::SessionExpired, ErrorCode::NotAuthenticated];
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const REJECTED: [ErrorCode; 2] = [ErrorCode::AuthRejected, ErrorCode::AuthChallenge];

impl Online {
    pub fn new(connect: Connector) -> Self {
        Self { connect, state: Mutex::default(), connecting: Mutex::new(()) }
    }

    /// 现在登录（登录框）。remember：留着密码供过期重登。
    pub fn login(&self, login: Login, remember: bool) -> AppResult<()> {
        let _one = guard(&self.connecting);
        let server = (self.connect)(&login)?;
        let mut state = guard(&self.state);
        if let Some(old) = state.server.replace(server) {
            old.close();
        }
        state.login = remember.then_some(login);
        state.generation += 1;
        Ok(())
    }

    /// 快速启动：记住密码，第一次需要服务器时再登录。
    pub fn defer(&self, login: Login) {
        let mut state = guard(&self.state);
        if let Some(old) = state.server.take() {
            old.close();
        }
        state.login = Some(login);
    }

    pub fn logout(&self) {
        let mut state = guard(&self.state);
        if let Some(old) = state.server.take() {
            old.close();
        }
        state.login = None;
    }

    pub fn signed_in(&self) -> bool {
        guard(&self.state).server.is_some()
    }

    /// 推送用当前的会话；不为它登录（收信会登录）。
    pub fn push_credentials(&self) -> AppResult<Option<Credentials>> {
        let server = guard(&self.state).server.clone();
        server.map_or(Ok(None), |s| s.push_credentials())
    }

    fn sign_in(&self, seen: Option<u64>) -> AppResult<Arc<dyn Server>> {
        let _one = guard(&self.connecting);
        let (login, current, generation) = {
            let s = guard(&self.state);
            (s.login.clone(), s.server.clone(), s.generation)
        };
        if let Some(server) = current.filter(|_| seen.is_none_or(|g| g != generation)) {
            return Ok(server); // 别的线程已经（重新）登录。
        }
        let login = login.ok_or_else(|| AppError::new(ErrorCode::NotAuthenticated))?;
        match (self.connect)(&login) {
            Ok(server) => {
                let mut s = guard(&self.state);
                if let Some(old) = s.server.replace(server.clone()) {
                    old.close();
                }
                s.generation += 1;
                Ok(server)
            }
            Err(e) => {
                if REJECTED.contains(&e.code) {
                    guard(&self.state).login = None; // 被拒的密码不反复尝试。
                }
                Err(e)
            }
        }
    }

    /// 在会话上执行；过期时（有记住的密码）重登一次再试。
    pub fn run<T>(&self, op: impl Fn(&dyn Server) -> AppResult<T>) -> AppResult<T> {
        let (server, generation, can_retry) = {
            let s = guard(&self.state);
            (s.server.clone(), s.generation, s.login.is_some())
        };
        let server = match server {
            Some(server) => server,
            None => self.sign_in(None)?,
        };
        match op(&*server) {
            Err(e) if REAUTH.contains(&e.code) && can_retry => {
                let server = self.sign_in(Some(generation))?;
                op(&*server)
            }
            other => other,
        }
    }
}

macro_rules! online {
    ($( $tr:path { $( fn $name:ident(&self $(, $arg:ident : $ty:ty)*) -> $ret:ty; )* } )*) => {
        $( impl $tr for Online {
            $( fn $name(&self $(, $arg: $ty)*) -> $ret { self.run(|s| <dyn Server as $tr>::$name(s $(, $arg)*)) } )*
        } )*
    };
}

online! {
MailServer {
    fn list_folders(&self, mailbox: &Mailbox) -> AppResult<Vec<Folder>>;
    fn list_messages(&self, folder_id: &str, offset: i64, limit: i64, mailbox: &Mailbox) -> AppResult<MessagePage>;
    fn fetch_mime(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>>;
    fn read_structure(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Map<String, Value>>;
    fn fetch_part(&self, message_id: &str, part: &str, mailbox: &Mailbox) -> AppResult<Vec<u8>>;
    fn shared_mailboxes(&self) -> AppResult<Vec<SharedMailbox>>;
    fn set_flags(&self, ids: &[String], flags: &Map<String, Value>, mailbox: &Mailbox) -> AppResult<Vec<String>>;
    fn list_tags(&self) -> AppResult<Vec<Tag>>;
    fn manage_tags(&self, op: TagOp, payload: &[Value]) -> AppResult<()>;
    fn update_message_tags(&self, ids: &[String], add: &[String], remove: &[String]) -> AppResult<Vec<String>>;
    fn tagged_messages(&self, tag_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage>;
    fn respond_invitation(&self, message_id: &str, answer: InviteAnswer) -> AppResult<()>;
    fn public_certificates(&self, emails: &[String]) -> AppResult<BTreeMap<String, String>>;
    fn move_messages(&self, ids: &[String], folder_id: &str, mailbox: &Mailbox) -> AppResult<Vec<String>>;
    fn report_spam(&self, ids: &[String], spam: bool) -> AppResult<Vec<String>>;
    fn delete_messages(&self, ids: &[String], mailbox: &Mailbox) -> AppResult<Vec<String>>;
    fn empty_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()>;
    fn unread_ids(&self, folder_id: &str, mailbox: &Mailbox, limit: usize) -> AppResult<Vec<String>>;
    fn create_folder(&self, name: &str, parent: Option<&str>, mailbox: &Mailbox) -> AppResult<String>;
    fn rename_folder(&self, folder_id: &str, name: &str, mailbox: &Mailbox) -> AppResult<()>;
    fn delete_folder(&self, folder_id: &str, mailbox: &Mailbox) -> AppResult<()>;
    fn sender_lists(&self) -> AppResult<SenderLists>;
    fn set_sender_lists(&self, safelist: Option<&[String]>, refuselist: Option<&[String]>) -> AppResult<()>;
    fn search(&self, pattern: &str, offset: i64, limit: i64, filters: &SearchFilters) -> AppResult<SearchResult>;
}
ComposeServer {
    fn compose_continue(&self, attrs: &Map<String, Value>) -> AppResult<String>;
    fn prepare_reply(&self, source_id: &str, kind: ReplyKind, is_html: bool, mailbox: &Mailbox) -> AppResult<String>;
    fn upload_attachment(&self, compose_id: &str, attachment: &DraftAttachment, inlined: bool) -> AppResult<Value>;
    fn compose_data_url(&self, compose_id: &str, attachment_id: &str) -> AppResult<String>;
    fn compose_submit(&self, action: ComposeAction, compose_id: &str, attrs: &Map<String, Value>) -> AppResult<Value>;
    fn deliver_preencoded(&self, compose_id: &str, fields: &[(&str, &str)], letter: &str) -> AppResult<Value>;
    fn account_zone(&self) -> AppResult<chrono::FixedOffset>;
}
SentServer {
    fn delivery_history(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<DeliveryRecord>>;
    fn recall(&self, message_id: &str) -> AppResult<RecallResult>;
    fn scheduled_messages(&self, limit: i64) -> AppResult<Vec<MessageSummary>>;
    fn unschedule(&self, message_id: &str) -> AppResult<String>;
}
DirectoryServer {
    fn match_contacts(&self, keyword: &str, limit: usize) -> AppResult<Vec<Candidate>>;
    fn directory_tree(&self) -> AppResult<Vec<Department>>;
    fn directory_members(&self, dn: &str) -> AppResult<(Vec<Person>, usize)>;
    fn person_details(&self, email: &str) -> AppResult<Option<PersonDetails>>;
    fn head_image(&self, uid: &str) -> AppResult<Option<Vec<u8>>>;
    fn personal_contacts(&self) -> AppResult<Vec<Candidate>>;
}
RuleServer {
    fn mail_rules(&self) -> AppResult<Vec<Map<String, Value>>>;
    fn add_mail_rule(&self, rule: &Map<String, Value>) -> AppResult<()>;
    fn update_mail_rule(&self, rule: &Value) -> AppResult<()>;
    fn remove_mail_rule(&self, id: &Value) -> AppResult<()>;
    fn move_mail_rule(&self, id: &Value, neighbour: &Value) -> AppResult<()>;
    fn set_mail_rule_disabled(&self, id: &Value, disabled: bool) -> AppResult<()>;
    fn rule_matches(&self, id: &Value, folder_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage>;
    fn auto_reply(&self) -> AppResult<AutoReply>;
    fn set_auto_reply(&self, view: &AutoReply) -> AppResult<AutoReply>;
}
}

impl crate::App {
    /// 实时推送：服务器有变化时调用 `changed`，连上、断开时调用 `connected(是否连着)`。没有推送时定时收信照常。
    pub fn push(
        &self,
        changed: impl Fn() + Send + Sync + 'static,
        connected: impl Fn(bool) + Send + Sync + 'static,
    ) -> PushClient {
        let (online, log) = (self.online.clone(), self.data_dir.join("hongyan-push.log"));
        let changes = log.clone();
        PushClient::new(
            Arc::new(move || online.push_credentials().map_err(|_| ())),
            Arc::new(move |_| {
                hy_core::diagnostics::append(&changes, "event -> refresh");
                changed();
            }),
            Arc::new(move |state, code| {
                hy_core::diagnostics::append(
                    &log,
                    format!("{} {}", state.as_str(), code.map_or("", PushError::as_str)).trim_end(),
                );
                connected(state == PushState::Connected);
            }),
            Environment::real(Arc::new(hy_protocol::http::UreqClient::new(TIMEOUT))),
        )
    }
}
