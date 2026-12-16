//! 标签（本人邮箱）与会议邀请答复。

use crate::Row;
use crate::read::{Mail, OFFLINE, stored};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_protocol::delivery::InviteAnswer;
use hy_protocol::settings::{TAG_LIMIT, Tag, TagOp, clean_tag_name, new_tag_id, stored_color};
use serde::Serialize;
use serde_json::json;

const TAG_PAGE: i64 = 50;
const ANSWERS_KEEP: usize = 500;

#[derive(Clone, Debug, Serialize)]
pub struct Tags {
    pub tags: Vec<Tag>,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct TagView {
    pub rows: Vec<Row>,
    pub total: Option<i64>,
    pub more: bool,
}

impl Mail {
    /// 标签列表；离线时用上次的。
    pub fn tags(&self, refresh: bool) -> AppResult<Tags> {
        let cached: Option<Vec<Tag>> = self.cache.get("tags");
        let tags = match cached {
            Some(t) if !refresh => t,
            cached => match self.server.list_tags() {
                Ok(t) => {
                    self.cache.set("tags", &t).map_err(stored)?;
                    t
                }
                Err(e) if OFFLINE.contains(&e.code) && cached.is_some() => cached.unwrap_or_default(),
                Err(e) => return Err(e),
            },
        };
        Ok(Tags { tags, limit: TAG_LIMIT })
    }

    /// 新建（`tag_id` 为空）或改名/改色。返回保存后的列表和标签 id。
    pub fn save_tag(&self, name: &str, color: &str, tag_id: Option<&str>) -> AppResult<(Tags, String)> {
        let name = clean_tag_name(name)?;
        let current = self.tags(true)?.tags;
        if current.iter().any(|t| t.name == name && Some(t.id.as_str()) != tag_id) {
            return Err(ErrorCode::TagExists.into());
        }
        let attrs = json!({"name": name, "color": stored_color(color)?});
        let id = match tag_id {
            None => {
                if current.len() >= TAG_LIMIT {
                    return Err(ErrorCode::TagLimit.into());
                }
                let existing: Vec<String> = current.iter().map(|t| t.id.clone()).collect();
                let id = new_tag_id(&existing, chrono::Utc::now().timestamp_millis())?;
                self.server.manage_tags(TagOp::Add, &[json!([id, attrs])])?;
                id
            }
            Some(id) => {
                if !current.iter().any(|t| t.id == id) {
                    return Err(ErrorCode::InvalidTag.into());
                }
                self.server.manage_tags(TagOp::Update, &[json!([id, attrs])])?;
                id.to_owned()
            }
        };
        let result = self.tags(true)?;
        if !result.tags.iter().any(|t| t.id == id && t.name == name) {
            return Err(ErrorCode::TagUnconfirmed.into());
        }
        Ok((result, id))
    }

    /// 删除标签。缓存的行在下次刷新时去掉这个标签；页面隐藏不认识的 id。
    pub fn delete_tag(&self, tag_id: &str) -> AppResult<Tags> {
        if !self.tags(true)?.tags.iter().any(|t| t.id == tag_id) {
            return Err(ErrorCode::InvalidTag.into());
        }
        self.server.manage_tags(TagOp::Delete, &[json!(tag_id)])?;
        let result = self.tags(true)?;
        if result.tags.iter().any(|t| t.id == tag_id) {
            return Err(ErrorCode::TagUnconfirmed.into());
        }
        Ok(result)
    }

    /// 给本人邮箱的邮件加/去标签（每次最多 100 封）。
    pub fn tag_messages(&self, ids: &[String], add: &[String], remove: &[String]) -> AppResult<Vec<String>> {
        let known: Vec<String> = self.tags(false)?.tags.into_iter().map(|t| t.id).collect();
        if ids.is_empty() || ids.iter().any(|m| self.locate(m).1.is_some()) {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        let unknown = add.iter().chain(remove).any(|t| !known.contains(t));
        if (add.is_empty() && remove.is_empty()) || unknown || add.iter().any(|t| remove.contains(t)) {
            return Err(ErrorCode::InvalidTag.into());
        }
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        // 前面的批已生效、后面的批失败时，已生效的照样记进缓存。
        let mut done = Vec::new();
        let mut error = None;
        for chunk in unique.chunks(100) {
            match self.server.update_message_tags(chunk, add, remove) {
                Ok(confirmed) => done.extend(confirmed),
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        for mid in &done {
            self.cache
                .modify(mid, |r| {
                    r.tags.retain(|t| !remove.contains(t));
                    for t in add {
                        if !r.tags.contains(t) {
                            r.tags.push(t.clone());
                        }
                    }
                })
                .map_err(stored)?;
        }
        match error {
            Some(e) if done.is_empty() => Err(e),
            _ => Ok(done),
        }
    }

    /// 一个标签在各文件夹（除已删除）里的邮件，新的在前。放进缓存，但绝不当作完整窗口。
    pub fn tag_view(&self, tag_id: &str, offset: i64) -> AppResult<TagView> {
        let page = self.server.tagged_messages(tag_id, offset, TAG_PAGE)?;
        let rows: Vec<Row> = page.items.iter().map(Row::from_summary).collect();
        let mut fids: Vec<&str> = rows.iter().map(|r| r.fid.as_str()).collect();
        fids.sort_unstable();
        fids.dedup();
        for fid in fids {
            let batch: Vec<Row> = rows.iter().filter(|r| r.fid == fid).cloned().collect();
            self.cache.put_summaries(fid, &batch, false).map_err(stored)?;
        }
        let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        let more = count > 0 && page.total.map_or(count == TAG_PAGE, |t| offset + count < t);
        Ok(TagView { rows, total: page.total, more })
    }

    /// 接受/暂定/拒绝会议邀请（服务器通知组织者）。共享邮箱请在网页版答复。
    pub fn respond_invitation(&self, mid: &str, answer: &str) -> AppResult<()> {
        let parsed = InviteAnswer::parse(answer)?;
        let (remote, mailbox) = self.locate(mid);
        if mailbox.is_some() {
            return Err(ErrorCode::OperationNotAllowed.into());
        }
        let document = self.document(mid)?;
        let card = if document.doc.encryption_state == hy_core::consent::EncryptionState::None {
            self.cache.get_body(mid).ok().flatten().and_then(|raw| hy_mime::icalendar::find_invitation(&raw))
        } else {
            None
        };
        if !card.is_some_and(|c| c.method == "REQUEST" && !c.cancelled) {
            return Err(AppError::new(ErrorCode::InviteUnavailable));
        }
        self.server.respond_invitation(&remote, parsed)?;
        // 与原系统同一份记录（按答复先后，最多 500 条）。
        let mut answers: serde_json::Map<String, serde_json::Value> =
            self.cache.get("inviteAnswers").unwrap_or_default();
        answers.shift_remove(mid);
        answers.insert(mid.to_owned(), json!(answer));
        while answers.len() > ANSWERS_KEEP {
            let Some(oldest) = answers.keys().next().cloned() else { break };
            answers.shift_remove(&oldest);
        }
        self.cache.set("inviteAnswers", &answers).map_err(stored)?;
        Ok(())
    }
}
