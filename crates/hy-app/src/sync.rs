//! 收信同步、加密检查、附件打开与预览（原 backend 的 poll / encryption_check / open_attachment / attachment_preview）。

use crate::{App, Args, to_value};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::FolderRole;
use hy_mail::attachments::{is_blocked_open, safe_file_name};
use serde_json::{Map, Value, json};
use std::sync::atomic::Ordering;

const SYNC_METHODS: [&str; 4] = ["poll", "encryptionCheck", "openAttachment", "previewAttachment"];

/// 用系统默认程序打开一个文件（宿主提供；测试里换掉）。
pub type Opener = Box<dyn Fn(&std::path::Path) -> AppResult<()> + Send + Sync>;

fn joined<T>(r: std::thread::Result<AppResult<T>>) -> AppResult<T> {
    r.unwrap_or_else(|_| Err(AppError::new(ErrorCode::Internal)))
}

impl App {
    /// 刷新文件夹计数和收件箱第一页，报告新的未读邮件。第一次同步不报（全是“新”的）。
    fn poll(&self) -> AppResult<Value> {
        let account = self.account()?;
        let mail = &account.mail;
        let inbox = mail
            .folders(false)?
            .iter()
            .find(|f| f.role == Some(FolderRole::Inbox))
            .map_or_else(|| "1".to_owned(), |f| f.id.clone());
        let known = account.cache.known_ids(&inbox);
        let first_sync = known.is_empty() && account.cache.get::<bool>("inboxSynced").is_none();
        let has_shared = !self.usage.is_hidden("mail.shared") && !mail.shared_mailboxes(false)?.is_empty();
        let (page, folders, shared) = std::thread::scope(|s| {
            let page = s.spawn(|| mail.messages(&inbox, 0, 50, false));
            let folders = s.spawn(|| mail.folders(true));
            let shared = has_shared.then(|| s.spawn(|| mail.shared_mailboxes(true)));
            if !account.identity_fresh.load(Ordering::SeqCst) {
                s.spawn(|| self.refresh_identity(&account)); // 快速启动用的是缓存的身份：刷新一次。
            }
            (joined(page.join()), joined(folders.join()), shared.map(|h| joined(h.join())))
        });
        let (page, folders) = (page?, folders?);
        account.cache.set("inboxSynced", &true).map_err(|_| crate::stored())?;
        let fresh: Vec<&hy_mail::Row> = if first_sync {
            Vec::new()
        } else {
            page.rows.iter().filter(|r| !known.contains(&r.id) && !r.flag("read")).collect()
        };
        let mut result = json!({"folders": to_value(&folders)?, "inbox": inbox, "rows": to_value(&page.rows)?,
            "total": page.total, "new": to_value(&fresh)?});
        match shared {
            Some(Ok(boxes)) => result["shared"] = to_value(boxes)?, // 只更新计数，不提醒。
            Some(Err(e)) if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) => return Err(e),
            _ => {}
        }
        Ok(result)
    }

    /// 打开附件：复制到数据目录的 opened/ 再交给默认程序。程序和脚本不能直接打开。
    fn open_attachment(&self, mid: &str, part: &str) -> AppResult<Value> {
        let attachment = self.account()?.mail.attachment(mid, part)?;
        if is_blocked_open(&attachment.name) {
            return Err(ErrorCode::AttachmentBlocked.into());
        }
        let folder = self.data_dir.join("opened").join(hy_core::id::random_hex(6));
        std::fs::create_dir_all(&folder).map_err(|_| crate::stored())?;
        let target = folder.join(safe_file_name(&attachment.name));
        std::fs::write(&target, &attachment.data).map_err(|_| crate::stored())?;
        match crate::guard(&self.opener).as_ref() {
            Some(open) => open(&target)?,
            None => return Err(ErrorCode::OperationNotAllowed.into()),
        }
        Ok(json!(true))
    }

    /// 宿主提供“用默认程序打开”。
    pub fn set_opener(&self, opener: Opener) {
        *crate::guard(&self.opener) = Some(opener);
    }

    pub(crate) fn sync_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !SYNC_METHODS.contains(&method) {
            return Ok(None);
        }
        let a = Args(params);
        let value = match method {
            "poll" => self.poll()?,
            "encryptionCheck" => {
                let recipients: Vec<String> = params
                    .get("recipients")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                    .collect();
                let addresses = hy_core::address::normalize_recipients(&recipients)?;
                let account = self.account()?;
                let found = if addresses.is_empty() {
                    Default::default()
                } else {
                    account.sending.certificates.find(&addresses)?
                };
                let (covered, missing): (Vec<String>, Vec<String>) =
                    addresses.into_iter().partition(|a| found.contains_key(&a.to_lowercase()));
                json!({"missing": missing, "covered": covered})
            }
            "openAttachment" => self.open_attachment(a.str("mid")?, a.str("part")?)?,
            "previewAttachment" => {
                to_value(self.account()?.mail.attachment_preview(a.str("mid")?, a.str("part")?, None)?)?
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
