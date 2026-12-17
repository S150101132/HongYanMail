//! 发件记录：任何可能不可撤回的提交之前，先落盘一条发送意图。
//!
//! 状态：Preparing → Submitting → Accepted / Unknown；准备阶段出错为 Failed（可以再发）。
//! Unknown（结果不确定）永远不会自动重发：用户去“已发送”核对后标记为 Reviewed。
//! 程序中途退出：Submitting 视为 Unknown，Preparing 视为 Failed。
//! 记录格式与原系统一致（`sends/<id>.bin`）。

use crate::draft::Draft;
use crate::read::lock;
use crate::records::Records;
use crate::send::{Prepared, Submitter};
use hy_core::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendJob {
    pub local_id: String,
    pub draft: Draft,
    #[serde(default)]
    pub compose_id: Option<String>,
    pub state: String,
    #[serde(default)]
    pub submitted_at: Option<String>,
    /// 本机构建好的 S/MIME 邮件（base64）。
    #[serde(default, with = "optional_base64")]
    pub payload: Option<Vec<u8>>,
    #[serde(default)]
    pub payload_digest: Option<String>,
    #[serde(default, deserialize_with = "crate::draft::null_default")]
    pub envelope_recipients: Vec<String>,
    #[serde(default, deserialize_with = "crate::draft::null_default")]
    pub encrypted: bool,
    #[serde(default)]
    pub failure_code: Option<String>,
}

mod optional_base64 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(b) => s.serialize_str(&hy_core::attachment::base64_bytes::encode(b)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        use base64::Engine;
        let text: Option<String> = Option::deserialize(d)?;
        text.map(|t| t.chars().filter(|c| !c.is_whitespace()).collect::<String>())
            .map(|t| base64::engine::general_purpose::STANDARD.decode(t).map_err(serde::de::Error::custom))
            .transpose()
    }
}

/// 结果不确定、等用户核对的状态。
const UNSURE: [&str; 2] = ["Unknown", "Reconciling"];

/// 把草稿交给服务器的方式（测试里换成假的）。
pub trait Delivery: Send + Sync {
    fn prepare(&self, draft: &Draft) -> AppResult<Prepared>;
    fn deliver(&self, prepared: &Prepared, draft: &Draft) -> AppResult<Value>;
    fn prepare_encrypted(&self, draft: &Draft) -> AppResult<Prepared>;
    fn submit_encrypted(&self, prepared: &Prepared, payload: &[u8], draft: &Draft) -> AppResult<Value>;
}

impl Delivery for Submitter {
    fn prepare(&self, draft: &Draft) -> AppResult<Prepared> {
        Submitter::prepare(self, draft)
    }
    fn deliver(&self, prepared: &Prepared, draft: &Draft) -> AppResult<Value> {
        Submitter::deliver(self, prepared, draft)
    }
    fn prepare_encrypted(&self, draft: &Draft) -> AppResult<Prepared> {
        Submitter::prepare_encrypted(self, draft)
    }
    fn submit_encrypted(&self, prepared: &Prepared, payload: &[u8], draft: &Draft) -> AppResult<Value> {
        Submitter::submit_encrypted(self, prepared, payload, draft)
    }
}

/// 本机构建 S/MIME 邮件（签名和/或为每个收件人及自己加密）。
pub type BuildSmime = Box<dyn Fn(&Draft) -> AppResult<Vec<u8>> + Send + Sync>;

pub struct Outbox {
    records: Records,
    delivery: Arc<dyn Delivery>,
    build_smime: BuildSmime,
    /// (草稿 id, 版本) → 发件记录：同一版本只提交一次。
    snapshots: Mutex<HashMap<(String, i64), String>>,
    sending: Mutex<()>,
}

impl std::fmt::Debug for Outbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbox").field("records", &self.records).finish_non_exhaustive()
    }
}

fn new_id() -> String {
    (0..16).map(|_| format!("{:02x}", fastrand::u8(..))).collect()
}

fn persist_failed(code: ErrorCode) -> AppError {
    // 记录写不进去时，不能声称结果确定。
    if code == ErrorCode::SendOutcomeUnknown {
        AppError::new(code)
    } else {
        AppError::new(ErrorCode::LocalStorageUnavailable)
    }
}

impl Outbox {
    /// 打开时先恢复中断的记录。
    pub fn new(
        dir: &Path,
        protector: Arc<dyn hy_vault::Protector>,
        delivery: Arc<dyn Delivery>,
        build_smime: BuildSmime,
    ) -> Self {
        let me = Self {
            records: Records::new(dir, protector),
            delivery,
            build_smime,
            snapshots: Mutex::new(HashMap::new()),
            sending: Mutex::new(()),
        };
        let jobs = me.recover();
        *lock(&me.snapshots) = jobs
            .into_iter()
            .filter(|j| j.state != "Failed")
            .map(|j| ((j.draft.local_id, j.draft.revision), j.local_id))
            .collect();
        me
    }

    fn persist(&self, job: &SendJob) -> AppResult<()> {
        self.records.write(&job.local_id, job)
    }

    pub fn load(&self, local_id: &str) -> AppResult<SendJob> {
        self.records.read(local_id)?.ok_or_else(|| ErrorCode::InvalidLocalId.into())
    }

    fn jobs(&self) -> Vec<SendJob> {
        self.records.list().into_iter().filter_map(|(id, _)| self.records.read::<SendJob>(&id).ok().flatten()).collect()
    }

    /// 读不出的发件记录（原文件保留）：可能是一次不确定的发送，界面要提示用户核对。
    pub fn unreadable(&self) -> Vec<String> {
        self.records
            .list()
            .into_iter()
            .filter(|(id, _)| !matches!(self.records.read::<SendJob>(id), Ok(Some(_))))
            .map(|(id, _)| id)
            .collect()
    }

    /// 中断的记录：提交中/核对中 → Unknown；准备中 → Failed。
    pub fn recover(&self) -> Vec<SendJob> {
        let _g = self.records.guard();
        let mut out = Vec::new();
        for mut job in self.jobs() {
            let next = match job.state.as_str() {
                "Submitting" | "Reconciling" => Some("Unknown"),
                "Preparing" => Some("Failed"),
                _ => None,
            };
            if let Some(state) = next {
                job.state = state.to_owned();
                let _ = self.persist(&job);
            }
            out.push(job);
        }
        out
    }

    /// 发送一个已保存的草稿版本。同一版本重复调用返回同一条记录，不会发两次。
    /// 准备阶段的错误记为 Failed（登录失效另外向上报）；提交后拿不到确定回执记为 Unknown。
    pub fn request_send(&self, draft: &Draft) -> AppResult<SendJob> {
        let _sending = lock(&self.sending);
        let key = (draft.local_id.clone(), draft.revision);
        if let Some(id) = lock(&self.snapshots).get(&key).cloned() {
            return self.load(&id);
        }
        // 这份草稿有一次结果不确定的发送：用户核对（标记已核对）之前，任何版本都不再提交。
        // 锁在手里，没有提交在进行：停在“提交中”的记录（最后一次落盘失败）也算不确定。
        if let Some(unsure) = self.unsure(true).into_iter().find(|j| j.draft.local_id == draft.local_id) {
            return Ok(unsure);
        }
        let mut job = SendJob {
            local_id: new_id(),
            draft: draft.clone(),
            compose_id: None,
            state: "Preparing".into(),
            submitted_at: None,
            payload: None,
            payload_digest: None,
            envelope_recipients: Vec::new(),
            encrypted: false,
            failure_code: None,
        };
        self.persist(&job)?;
        lock(&self.snapshots).insert(key.clone(), job.local_id.clone());
        let prepared = match self.prepare(draft, &mut job) {
            Ok(p) => p,
            Err(e) => {
                // 这里还没提交：用户可以放心重发。
                job.state = "Failed".into();
                job.failure_code = Some(e.code.as_str().to_owned());
                let written = self.persist(&job);
                lock(&self.snapshots).remove(&key);
                written?;
                if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) {
                    return Err(e);
                }
                return Ok(job);
            }
        };
        job.state = "Submitting".into();
        job.submitted_at = Some(chrono::Utc::now().to_rfc3339());
        if let Err(e) = self.persist(&job) {
            lock(&self.snapshots).remove(&key); // 还没提交。
            return Err(e);
        }
        let response = match &job.payload {
            Some(payload) => self.delivery.submit_encrypted(&prepared, payload, draft),
            None => self.delivery.deliver(&prepared, draft),
        };
        job.state = if response.is_ok_and(|r| r.is_object()) { "Accepted" } else { "Unknown" }.into();
        // 写失败时，之前落盘的 Submitting 在恢复时变成 Unknown。
        self.persist(&job).map_err(|_| persist_failed(ErrorCode::SendOutcomeUnknown))?;
        Ok(job)
    }

    /// 提交之前能做的都在这里做完（检查、构建、开会话）：这里出错就是“没发出”，可以重发。
    fn prepare(&self, draft: &Draft, job: &mut SendJob) -> AppResult<Prepared> {
        draft.check()?;
        let envelope = draft.envelope()?;
        if envelope.is_empty() {
            return Err(ErrorCode::RecipientRequired.into());
        }
        draft.sender()?;
        job.envelope_recipients.clone_from(&envelope);
        let prepared = if draft.is_smime() {
            let payload = (self.build_smime)(draft)?;
            crate::send::ascii_letter(&payload)?;
            let prepared = self.delivery.prepare_encrypted(draft)?;
            job.payload_digest = Some(Sha256::digest(&payload).iter().map(|b| format!("{b:02x}")).collect());
            job.payload = Some(payload);
            job.encrypted = true;
            prepared
        } else {
            self.delivery.prepare(draft)?
        };
        job.compose_id = Some(prepared.compose_id.clone());
        Ok(prepared)
    }

    /// 结果不确定、等用户去“已发送”核对的记录（只读，不改别的线程可能正在提交的记录）。
    pub fn review_jobs(&self) -> Vec<SendJob> {
        // 没有发送在进行时，“提交中”的记录就是卡住的（落盘失败），也要用户核对。
        let idle = self.sending.try_lock().is_ok();
        self.unsure(idle)
    }

    fn unsure(&self, stuck_submitting: bool) -> Vec<SendJob> {
        let unsure = |s: &str| UNSURE.contains(&s) || (stuck_submitting && s == "Submitting");
        let mut jobs: Vec<SendJob> = self.jobs().into_iter().filter(|j| unsure(&j.state)).collect();
        jobs.sort_by(|a, b| a.submitted_at.cmp(&b.submitted_at));
        jobs
    }

    /// 用户核对过了：记为 Reviewed，仍然不会重发。
    pub fn dismiss(&self, local_id: &str) -> AppResult<()> {
        let _sending = lock(&self.sending);
        let mut job = self.load(local_id)?;
        if !UNSURE.contains(&job.state.as_str()) && job.state != "Submitting" {
            return Err(ErrorCode::InvalidMailAction.into());
        }
        job.state = "Reviewed".into();
        self.persist(&job)
    }
}
