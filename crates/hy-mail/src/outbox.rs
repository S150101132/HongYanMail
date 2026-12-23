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
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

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
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub envelope_recipients: Vec<String>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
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

/// 一份发件记录里常要看的几样。记录带着整封信和附件，全部解密一遍要好几秒，所以另存一份目录；
/// 只有已经定了的（不会再变）、大小和修改时间也对得上的才用，否则重读那一份。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    stamp: Option<(u64, u64)>,
    pub state: String,
    pub draft_id: String,
    pub revision: i64,
    pub subject: String,
    pub submitted_at: Option<String>,
}

impl Entry {
    fn of(job: &SendJob, stamp: Option<(u64, u64)>) -> Self {
        Self {
            stamp,
            state: job.state.clone(),
            draft_id: job.draft.local_id.clone(),
            revision: job.draft.revision,
            subject: job.draft.subject.clone(),
            submitted_at: job.submitted_at.clone(),
        }
    }

    /// 不用再读的：状态不会再变，文件也没动过。不确定的每次都看原件。
    fn settled(&self, now: Option<(u64, u64)>) -> bool {
        ["Accepted", "Reviewed", "Failed"].contains(&self.state.as_str()) && now.is_some() && self.stamp == now
    }
}

#[derive(Default)]
struct Index {
    /// 第一次用到时才读，并恢复上次中断的记录。
    opened: bool,
    entries: BTreeMap<String, Entry>,
    /// 读不出的记录：可能只是一时被别的程序占着，每次都再试。
    unreadable: Vec<String>,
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
    index: Mutex<Index>,
    sending: Mutex<()>,
}

impl std::fmt::Debug for Outbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbox").field("records", &self.records).finish_non_exhaustive()
    }
}

fn new_id() -> String {
    hy_core::id::random_hex(16)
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
    /// 不读记录：第一次用到时才读目录、恢复中断的记录（见 `index`）。
    pub fn new(
        dir: &Path,
        protector: Arc<dyn hy_vault::Protector>,
        delivery: Arc<dyn Delivery>,
        build_smime: BuildSmime,
    ) -> Self {
        Self {
            records: Records::new(dir, protector),
            delivery,
            build_smime,
            index: Mutex::default(),
            sending: Mutex::new(()),
        }
    }

    fn persist(&self, job: &SendJob) -> AppResult<()> {
        let mut index = lock(&self.index); // 写和读目录错开：Windows 上正被读的文件换不掉。
        self.records.write(&job.local_id, job)?;
        if index.opened {
            let stamp = self.records.stamp(&job.local_id);
            index.entries.insert(job.local_id.clone(), Entry::of(job, stamp));
            self.records.write_index(&index.entries);
        }
        Ok(())
    }

    pub fn load(&self, local_id: &str) -> AppResult<SendJob> {
        drop(self.index());
        self.records.read(local_id)?.ok_or_else(|| ErrorCode::InvalidLocalId.into())
    }

    /// 和文件夹对过的目录：只读新的和变了的记录。第一次用到时恢复中断的：提交中/核对中 → Unknown；准备中 → Failed。
    fn index(&self) -> MutexGuard<'_, Index> {
        let mut index = lock(&self.index);
        let first = !index.opened;
        if first {
            index.entries = self.records.read_index().unwrap_or_default();
        }
        let before = index.entries.clone();
        let old = std::mem::take(&mut index.entries);
        index.unreadable.clear();
        for (id, _) in self.records.list() {
            let stamp = self.records.stamp(&id);
            if let Some(entry) = old.get(&id).filter(|e| e.settled(stamp)) {
                index.entries.insert(id, entry.clone());
                continue;
            }
            match self.records.read::<SendJob>(&id) {
                Ok(Some(mut job)) => {
                    let next = match job.state.as_str() {
                        "Submitting" | "Reconciling" => "Unknown",
                        "Preparing" => "Failed",
                        _ => "",
                    };
                    let mut entry = Entry::of(&job, stamp);
                    if first && !next.is_empty() {
                        job.state = next.to_owned();
                        if self.records.write(&id, &job).is_ok() {
                            entry = Entry::of(&job, self.records.stamp(&id));
                        }
                    }
                    index.entries.insert(id, entry);
                }
                Ok(None) => {} // 刚被删掉。
                // 目录里认得它：留着，宁可这次发不出，也不当成没发过；下次再读原件。
                Err(_) => match old.get(&id) {
                    Some(known) => drop(index.entries.insert(id, Entry { stamp: None, ..known.clone() })),
                    None => index.unreadable.push(id),
                },
            }
        }
        index.opened = true;
        if index.entries != before {
            self.records.write_index(&index.entries);
        }
        index
    }

    /// 读不出的发件记录（原文件保留）：可能是一次不确定的发送，界面要提示用户核对。
    pub fn unreadable(&self) -> Vec<String> {
        self.index().unreadable.clone()
    }

    /// 发送一个已保存的草稿版本。同一版本重复调用返回同一条记录，不会发两次。
    /// 准备阶段的错误记为 Failed（登录失效另外向上报）；提交后拿不到确定回执记为 Unknown。
    pub fn request_send(&self, draft: &Draft) -> AppResult<SendJob> {
        let _sending = lock(&self.sending);
        // 同一版本只提交一次。锁在手里，停在“准备中”的不是正在发，是没发出（和 Failed 一样可以重发）。
        let same = |e: &Entry| {
            e.draft_id == draft.local_id
                && e.revision == draft.revision
                && !["Failed", "Preparing"].contains(&e.state.as_str())
        };
        let sent = self.index().entries.iter().find(|(_, e)| same(e)).map(|(id, _)| id.clone());
        if let Some(id) = sent {
            return self.load(&id);
        }
        // 这份草稿有一次结果不确定的发送：用户核对（标记已核对）之前，任何版本都不再提交。
        // 锁在手里，没有提交在进行：停在“提交中”的记录（最后一次落盘失败）也算不确定。
        if let Some(unsure) = self.unsure(true).into_iter().find(|(_, e)| e.draft_id == draft.local_id) {
            return self.load(&unsure.0);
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
        let prepared = match self.prepare(draft, &mut job) {
            Ok(p) => p,
            Err(e) => {
                // 这里还没提交：用户可以放心重发。
                job.state = "Failed".into();
                job.failure_code = Some(e.code.as_str().to_owned());
                self.persist(&job)?;
                if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) {
                    return Err(e);
                }
                return Ok(job);
            }
        };
        job.state = "Submitting".into();
        job.submitted_at = Some(chrono::Utc::now().to_rfc3339());
        self.persist(&job)?; // 失败时还没提交，记录停在“准备中”，可以重发。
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
    pub fn review_jobs(&self) -> Vec<(String, Entry)> {
        // 没有发送在进行时，“提交中”的记录就是卡住的（落盘失败），也要用户核对。
        let idle = self.sending.try_lock();
        self.unsure(idle.is_ok())
    }

    fn unsure(&self, stuck_submitting: bool) -> Vec<(String, Entry)> {
        let unsure = |s: &str| UNSURE.contains(&s) || (stuck_submitting && s == "Submitting");
        let mut jobs: Vec<(String, Entry)> = self
            .index()
            .entries
            .iter()
            .filter(|(_, e)| unsure(&e.state))
            .map(|(id, e)| (id.clone(), e.clone()))
            .collect();
        jobs.sort_by(|a, b| a.1.submitted_at.cmp(&b.1.submitted_at));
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
