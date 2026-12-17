//! 发送用例：检查 → 先存本机草稿 → （撤销发送的等待）→ 发件记录提交；断网进离线发件箱，
//! 恢复联网后按顺序补发。另有已发邮件的投递状态、撤回，以及定时邮件的列表与取消。
//!
//! 发后跟进（已回复/已转发、任务、助手进度）在应用层，按返回的草稿做。

use crate::Mail;
use crate::certs::Certificates;
use crate::draft::{Draft, DraftStore};
use crate::folders::mailbox_arg;
use crate::outbox::Outbox;
use crate::read::{OFFLINE, lock, stored};
use crate::tracking::{State, delivery_state, recall_state};
use hy_core::model::MessageSummary;
use hy_core::{AppResult, ErrorCode};
use hy_protocol::delivery::{DeliveryRecord, RecallResult};
use hy_protocol::{Coremail, Mailbox};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 已发邮件需要的服务器操作。
pub trait SentServer: Send + Sync {
    fn delivery_history(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<DeliveryRecord>>;
    fn recall(&self, message_id: &str) -> AppResult<RecallResult>;
    fn scheduled_messages(&self, limit: i64) -> AppResult<Vec<MessageSummary>>;
    fn unschedule(&self, message_id: &str) -> AppResult<String>;
}

impl SentServer for Coremail {
    fn delivery_history(&self, message_id: &str, mailbox: &Mailbox) -> AppResult<Vec<DeliveryRecord>> {
        Coremail::delivery_history(self, message_id, mailbox)
    }
    fn recall(&self, message_id: &str) -> AppResult<RecallResult> {
        Coremail::recall(self, message_id)
    }
    fn scheduled_messages(&self, limit: i64) -> AppResult<Vec<MessageSummary>> {
        Coremail::scheduled_messages(self, limit)
    }
    fn unschedule(&self, message_id: &str) -> AppResult<String> {
        Coremail::unschedule(self, message_id)
    }
}

/// 一次发送的结果。state：Accepted / Failed / Unknown / Queued / Held / NeedsCertificates / NeedsSigningKey / Cancelled。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    pub state: String,
    pub local_id: String,
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    pub subject: String,
    pub server_draft: bool,
    /// 已被接受的那份草稿（应用层做发后跟进用）。
    #[serde(skip)]
    pub accepted: Option<Draft>,
}

/// 离线发件箱的一项（kv `outbox`，与原系统同名同形）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    #[serde(rename = "localId")]
    pub local_id: String,
    pub subject: String,
    #[serde(rename = "queuedAt", default)]
    pub queued_at: String,
}

#[derive(Clone, Debug)]
struct Held {
    revision: i64,
    subject: String,
    until: Instant,
}

/// 发件箱视图。
#[derive(Clone, Debug, Default, Serialize)]
pub struct OutboxView {
    pub queued: Vec<Queued>,
    /// 结果不确定的发送：(记录 id, 草稿 id, 主题, 提交时间, 状态)。
    pub review: Vec<ReviewRow>,
    /// 撤销等待中退出程序而没发出的草稿。
    pub abandoned: Vec<Queued>,
    /// 撤销等待中的：(草稿 id, 主题, 还剩毫秒)。
    pub held: Vec<(String, String, u64)>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRow {
    pub id: String,
    pub local_id: String,
    pub subject: String,
    pub at: String,
    pub state: String,
}

/// 投递状态的一行。
#[derive(Clone, Debug, Serialize)]
pub struct DeliveryRow {
    pub email: String,
    pub name: String,
    #[serde(flatten)]
    pub state: State,
    pub time: String,
    pub recallable: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Delivery {
    pub rows: Vec<DeliveryRow>,
    pub counts: BTreeMap<String, usize>,
    pub read: usize,
    pub recallable: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecallRow {
    pub email: String,
    #[serde(flatten)]
    pub state: State,
    pub recalled: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Recalled {
    pub cancelled: bool,
    pub rows: Vec<RecallRow>,
    pub recalled: usize,
}

pub struct Sending {
    pub mail: Arc<Mail>,
    pub drafts: Arc<DraftStore>,
    pub outbox: Arc<Outbox>,
    pub certificates: Arc<Certificates>,
    pub server: Arc<dyn SentServer>,
    held: Mutex<HashMap<String, Held>>,
    /// 离线发件箱与“未发出”列表的读改写都在这把锁里。
    queue_lock: Mutex<()>,
    /// 一次补发一轮。
    flushing: Mutex<()>,
    /// 补发正在提交的草稿：这期间同一草稿不能再发。
    in_flight: Mutex<std::collections::HashSet<String>>,
}

impl std::fmt::Debug for Sending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sending").finish_non_exhaustive()
    }
}

fn lenient(items: Vec<serde_json::Value>) -> Vec<Queued> {
    let text =
        |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    items
        .iter()
        .filter_map(|v| {
            let local_id = text(v, "localId");
            (!local_id.is_empty()).then(|| Queued {
                local_id,
                subject: text(v, "subject"),
                queued_at: text(v, "queuedAt"),
            })
        })
        .collect()
}

fn offline(code: ErrorCode) -> bool {
    OFFLINE.contains(&code)
}

impl Sending {
    pub fn new(
        mail: Arc<Mail>,
        drafts: Arc<DraftStore>,
        outbox: Arc<Outbox>,
        certificates: Arc<Certificates>,
        server: Arc<dyn SentServer>,
    ) -> Self {
        Self {
            mail,
            drafts,
            outbox,
            certificates,
            server,
            held: Mutex::new(HashMap::new()),
            queue_lock: Mutex::new(()),
            flushing: Mutex::new(()),
            in_flight: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// 检查、保存、发送。`hold`：撤销发送的等待秒数（定时邮件不等）；`can_sign`：已解锁签名证书。
    pub fn send(&self, mut draft: Draft, hold: u64, can_sign: bool) -> AppResult<Sent> {
        if lock(&self.in_flight).contains(&draft.local_id) {
            // 后台补发正在提交这份草稿：结果出来之前不再发第二次。
            return Err(ErrorCode::SendOutcomeUnknown.into());
        }
        draft.revision += 1;
        if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
            return Err(ErrorCode::RecipientRequired.into());
        }
        let sender = draft.sender()?;
        // 共享邮箱只有发信权限才能以它的名义发；在存草稿和提交之前检查。
        if let Some(shared) = lock(&self.mail.shared).iter().find(|b| b.email.eq_ignore_ascii_case(&sender))
            && !shared.send
        {
            return Err(ErrorCode::SharedSendDenied.into());
        }
        if draft.schedule_at.is_some() {
            draft.check_schedule(chrono::Utc::now())?;
            if draft.is_smime() {
                // 服务器的定时发送收不了本机加密的邮件；绝不退回明文，让用户选择立即发送。
                return Err(ErrorCode::ScheduleEncryptedUnsupported.into());
            }
        }
        // 先留一份：发送失败也不丢内容。
        self.drafts.save(&draft)?;
        // 这份草稿从离线发件箱拿出来：之后是等待、补证书还是直接发，都由这一次决定，补发时不会再带上它。
        self.unqueue(&draft.local_id)?;
        let base = Sent {
            local_id: draft.local_id.clone(),
            revision: draft.revision,
            subject: draft.subject.clone(),
            server_draft: !draft.server_draft_id.is_empty(),
            ..Sent::default()
        };
        if draft.signature_required && !can_sign {
            // 要签名就绝不发未签名的：先解锁，或关掉签名。
            return Ok(Sent { state: "NeedsSigningKey".into(), ..base });
        }
        if draft.encryption_required {
            let recipients = draft.envelope()?;
            let mut wanted = recipients.clone();
            wanted.push(sender);
            match self.certificates.find(&wanted) {
                Ok(found) => {
                    let missing: Vec<String> =
                        recipients.into_iter().filter(|a| !found.contains_key(&a.to_lowercase())).collect();
                    if !missing.is_empty() {
                        // 用户决定：去掉这些人，或这封不加密。
                        return Ok(Sent { state: "NeedsCertificates".into(), missing, ..base });
                    }
                }
                // 断网：构建邮件时会再查一次，缺证书就在那里失败，绝不明文发出。
                Err(e) if offline(e.code) => {}
                Err(e) => return Err(e),
            }
        }
        if hold > 0 && draft.schedule_at.is_none() {
            lock(&self.held).insert(
                draft.local_id.clone(),
                Held {
                    revision: draft.revision,
                    subject: draft.subject.clone(),
                    until: Instant::now() + Duration::from_secs(hold),
                },
            );
            return Ok(Sent { state: "Held".into(), delay_ms: Some(hold * 1000), ..base });
        }
        self.dispatch(&draft)
    }

    /// 交给发件记录。提交前断网 → 离线发件箱；结果不确定（Unknown）不会自己重发。
    fn dispatch(&self, draft: &Draft) -> AppResult<Sent> {
        let (state, failure) = match self.outbox.request_send(draft) {
            Ok(job) => (job.state, job.failure_code),
            Err(e) if offline(e.code) => ("Failed".to_owned(), Some(e.code.as_str().to_owned())),
            Err(e) => return Err(e),
        };
        let is_offline = failure.as_deref().and_then(ErrorCode::parse).is_some_and(offline);
        let state = if state == "Failed" && is_offline {
            self.queue(draft)?;
            "Queued".to_owned()
        } else {
            self.unqueue(&draft.local_id)?;
            state
        };
        let mut sent = Sent {
            local_id: draft.local_id.clone(),
            revision: draft.revision,
            subject: draft.subject.clone(),
            server_draft: !draft.server_draft_id.is_empty(),
            failure: failure.filter(|_| state != "Queued"),
            ..Sent::default()
        };
        if state == "Accepted" {
            let _ = self.drafts.delete(&draft.local_id);
            if !draft.server_draft_id.is_empty() {
                let _ = self.mail.cache.purge(&draft.server_draft_id);
            }
            if draft.is_reply()
                && let Some(source) = &draft.reply_source_id
            {
                let id = match draft.reply_mailbox.strip_prefix('@').filter(|b| !b.is_empty()) {
                    Some(b) => format!("{source}@{b}"),
                    None => source.clone(),
                };
                let _ = self.mail.cache.modify(&id, |r| {
                    r.flags.insert("replied".into(), true);
                });
            }
            sent.accepted = Some(draft.clone());
        }
        sent.state = state;
        Ok(sent)
    }

    /// 撤销等待结束：没被撤销就发出。
    pub fn release(&self, local_id: &str, revision: i64) -> AppResult<Sent> {
        let cancelled =
            || Sent { state: "Cancelled".into(), local_id: local_id.to_owned(), revision, ..Sent::default() };
        {
            let mut held = lock(&self.held);
            match held.get(local_id) {
                Some(h) if h.revision == revision => {
                    held.remove(local_id);
                }
                _ => return Ok(cancelled()),
            }
        }
        let draft = self.drafts.load(local_id)?;
        if draft.revision != revision {
            return Ok(cancelled());
        }
        self.dispatch(&draft)
    }

    /// 撤销发送：什么都没发出，草稿原样回到写信窗口。
    pub fn cancel(&self, local_id: &str) -> AppResult<Draft> {
        if lock(&self.held).remove(local_id).is_none() {
            return Err(ErrorCode::SendNotHeld.into());
        }
        self.unqueue(local_id)?;
        self.drafts.load(local_id)
    }

    /// 程序在撤销等待中退出：这些草稿不发，留在本机草稿，下次启动提示。
    pub fn abandon_held(&self) -> AppResult<usize> {
        let held: Vec<(String, Held)> = lock(&self.held).drain().collect();
        if held.is_empty() {
            return Ok(0);
        }
        for (id, _) in &held {
            self.unqueue(id)?;
        }
        let _q = lock(&self.queue_lock);
        let mut stored_list = lenient(self.mail.cache.get::<Vec<serde_json::Value>>("unsentHeld").unwrap_or_default());
        stored_list.extend(held.iter().map(|(k, h)| Queued {
            local_id: k.clone(),
            subject: h.subject.clone(),
            queued_at: String::new(),
        }));
        self.mail.cache.set("unsentHeld", &stored_list).map_err(stored)?;
        Ok(held.len())
    }

    /// 宽松读取（旧记录可能缺字段或为 null），不会因为一项读不出就把整个队列当空的覆盖掉。
    fn queued(&self) -> Vec<Queued> {
        lenient(self.mail.cache.get::<Vec<serde_json::Value>>("outbox").unwrap_or_default())
    }

    fn queue(&self, draft: &Draft) -> AppResult<()> {
        let _q = lock(&self.queue_lock);
        let mut queue: Vec<Queued> = self.queued().into_iter().filter(|q| q.local_id != draft.local_id).collect();
        queue.push(Queued {
            local_id: draft.local_id.clone(),
            subject: draft.subject.clone(),
            queued_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        });
        self.mail.cache.set("outbox", &queue).map_err(stored)
    }

    fn unqueue(&self, local_id: &str) -> AppResult<()> {
        let _q = lock(&self.queue_lock);
        let queue = self.queued();
        if queue.iter().any(|q| q.local_id == local_id) {
            let rest: Vec<Queued> = queue.into_iter().filter(|q| q.local_id != local_id).collect();
            self.mail.cache.set("outbox", &rest).map_err(stored)?;
        }
        Ok(())
    }

    /// 发件箱：离线排队的、结果不确定的、撤销等待中退出没发的（看过一次就清掉）、正在等待的。
    pub fn view(&self) -> AppResult<OutboxView> {
        let review = self
            .outbox
            .review_jobs()
            .into_iter()
            .map(|j| ReviewRow {
                id: j.local_id,
                local_id: j.draft.local_id,
                subject: j.draft.subject,
                at: j.submitted_at.unwrap_or_default().chars().take(16).collect::<String>().replace('T', " "),
                state: j.state,
            })
            .chain(self.outbox.unreadable().into_iter().map(|id| ReviewRow {
                id,
                local_id: String::new(),
                subject: String::new(),
                at: String::new(),
                state: "Unreadable".into(),
            }))
            .collect();
        let _q = lock(&self.queue_lock);
        let abandoned = lenient(self.mail.cache.get::<Vec<serde_json::Value>>("unsentHeld").unwrap_or_default());
        if !abandoned.is_empty() {
            self.mail.cache.set("unsentHeld", &Vec::<Queued>::new()).map_err(stored)?;
        }
        let now = Instant::now();
        let held = lock(&self.held)
            .iter()
            .map(|(k, h)| {
                let left = u64::try_from(h.until.saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX);
                (k.clone(), h.subject.clone(), left)
            })
            .collect();
        Ok(OutboxView { queued: self.queued(), review, abandoned, held })
    }

    /// 从排队里拿出来（去编辑，或只留作草稿）。
    pub fn remove_queued(&self, local_id: &str) -> AppResult<OutboxView> {
        self.unqueue(local_id)?;
        self.view()
    }

    /// 用户已在“已发送”核对：从列表拿掉，不重发。
    pub fn dismiss_review(&self, job_id: &str) -> AppResult<OutboxView> {
        self.outbox.dismiss(job_id)?;
        self.view()
    }

    /// 网络恢复：按先后补发排队的草稿，遇到仍然断网的就停。
    pub fn flush(&self) -> AppResult<Vec<Sent>> {
        let _f = lock(&self.flushing);
        let mut results = Vec::new();
        let mut tried = std::collections::HashSet::new();
        loop {
            // 每一封都重新读队列，并在锁里把它取出来：用户刚移除或撤销的不会再被发出。
            let next = {
                let _q = lock(&self.queue_lock);
                let held = lock(&self.held);
                let queue = self.queued();
                let Some(entry) =
                    queue.iter().find(|q| !held.contains_key(&q.local_id) && !tried.contains(&q.local_id)).cloned()
                else {
                    break;
                };
                let rest: Vec<Queued> = queue.into_iter().filter(|q| q.local_id != entry.local_id).collect();
                self.mail.cache.set("outbox", &rest).map_err(stored)?;
                lock(&self.in_flight).insert(entry.local_id.clone());
                entry.local_id
            };
            tried.insert(next.clone());
            // 草稿已被删除或读不出：不再留在队列里。
            let Ok(draft) = self.drafts.load(&next) else {
                lock(&self.in_flight).remove(&next);
                continue;
            };
            let result = self.dispatch(&draft);
            lock(&self.in_flight).remove(&next);
            let result = result?;
            let stop = result.state == "Queued";
            results.push(result);
            if stop {
                break;
            }
        }
        Ok(results)
    }

    // ------------------------------------------------------------ 已发邮件

    /// 每个收件人的投递/阅读状态，文字只来自服务器自己的代码。
    pub fn delivery_status(&self, mid: &str) -> AppResult<Delivery> {
        let (remote, mailbox) = self.mail.locate(mid);
        let records = self.server.delivery_history(&remote, &mailbox_arg(mailbox.as_deref())?)?;
        let rows: Vec<DeliveryRow> = records
            .into_iter()
            .map(|r| DeliveryRow {
                state: delivery_state(r.result, r.recall),
                email: r.to,
                name: r.name,
                time: r.time,
                recallable: r.recallable,
            })
            .collect();
        let mut counts = BTreeMap::new();
        for r in &rows {
            *counts.entry(r.state.text.clone()).or_insert(0) += 1;
        }
        Ok(Delivery {
            read: rows.iter().filter(|r| r.state.kind == "read").count(),
            recallable: rows.iter().any(|r| r.recallable),
            counts,
            rows,
        })
    }

    /// 撤回。每一行都是服务器对那个收件人的回答。共享邮箱的撤回留在 webmail。
    pub fn recall(&self, mid: &str) -> AppResult<Recalled> {
        if self.mail.locate(mid).1.is_some() {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        let result = self.server.recall(mid)?;
        if result.cancelled {
            return Ok(Recalled { cancelled: true, rows: Vec::new(), recalled: 0 });
        }
        let rows: Vec<RecallRow> = result
            .states
            .into_iter()
            .map(|(email, code)| {
                let (state, recalled) = recall_state(code.as_i64());
                RecallRow { email, state, recalled }
            })
            .collect();
        Ok(Recalled { cancelled: false, recalled: rows.iter().filter(|r| r.recalled).count(), rows })
    }

    // ------------------------------------------------------------ 定时邮件

    /// 还在草稿箱里等待发出的定时邮件（服务器的文件夹说了算，不看本机时钟：晚了也还能取消）。
    pub fn scheduled(&self) -> AppResult<Vec<crate::Row>> {
        let drafts = hy_protocol::client::DRAFTS;
        let mut pending: Vec<crate::Row> = self
            .server
            .scheduled_messages(100)?
            .iter()
            .map(crate::Row::from_summary)
            .filter(|r| r.flag("scheduleDelivery") && r.fid == drafts)
            .collect();
        // 让阅读窗格能打开它们；不是完整的文件夹窗口。
        self.mail.cache.put_summaries(drafts, &pending, false).map_err(stored)?;
        pending.sort_by_key(|r| r.schedule_at.unwrap_or(0));
        Ok(pending)
    }

    /// 取消定时：服务器重新存成普通草稿，返回新草稿 id；本机缓存同步。
    pub fn unschedule(&self, mid: &str) -> AppResult<String> {
        if self.mail.locate(mid).1.is_some() {
            return Err(ErrorCode::DraftUnavailable.into());
        }
        let draft_id = self.server.unschedule(mid)?;
        if draft_id == mid {
            self.mail
                .cache
                .modify(mid, |r| {
                    r.flags.insert("scheduleDelivery".into(), false);
                    r.schedule_at = None;
                })
                .map_err(stored)?;
        } else {
            if let Some(mut row) = self.mail.cache.summary(mid) {
                row.id.clone_from(&draft_id);
                row.flags.insert("scheduleDelivery".into(), false);
                row.flags.insert("draft".into(), true);
                row.schedule_at = None;
                let fid = row.fid.clone();
                self.mail.cache.put_summaries(&fid, &[row], false).map_err(stored)?;
            }
            self.mail.cache.purge(mid).map_err(stored)?;
        }
        Ok(draft_id)
    }
}
