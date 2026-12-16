//! 收信规则与自动回复（账号设置，本人邮箱）。
//!
//! 每次修改后读回核对，服务器没确认就报错。“对已有邮件执行”由服务器列出匹配的收件箱邮件，
//! 再用已验证的批量移动/标记执行，因此可以撤销。

use crate::Row;
use crate::read::{Mail, lock};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::model::{FolderRole, MessagePage};
use hy_protocol::client::{Coremail, Mailbox};
use hy_protocol::settings::{APPLY_ACTIONS, AutoReply, RuleInput, RuleView, rule_server, rule_view, same_rule};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// “对已有邮件执行”一次最多处理的邮件数。
pub const RULE_APPLY_LIMIT: usize = 500;
const BATCH: usize = 100;

/// 规则与自动回复需要的服务器操作。
pub trait RuleServer: Send + Sync {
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

impl RuleServer for Coremail {
    fn mail_rules(&self) -> AppResult<Vec<Map<String, Value>>> {
        Coremail::mail_rules(self)
    }
    fn add_mail_rule(&self, rule: &Map<String, Value>) -> AppResult<()> {
        Coremail::add_mail_rule(self, rule)
    }
    fn update_mail_rule(&self, rule: &Value) -> AppResult<()> {
        Coremail::update_mail_rule(self, rule)
    }
    fn remove_mail_rule(&self, id: &Value) -> AppResult<()> {
        Coremail::remove_mail_rule(self, id)
    }
    fn move_mail_rule(&self, id: &Value, neighbour: &Value) -> AppResult<()> {
        Coremail::move_mail_rule(self, id, neighbour)
    }
    fn set_mail_rule_disabled(&self, id: &Value, disabled: bool) -> AppResult<()> {
        Coremail::set_mail_rule_disabled(self, id, disabled)
    }
    fn rule_matches(&self, id: &Value, folder_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        Coremail::rule_matches(self, id, folder_id, offset, limit)
    }
    fn auto_reply(&self) -> AppResult<AutoReply> {
        Coremail::auto_reply(self)
    }
    fn set_auto_reply(&self, view: &AutoReply) -> AppResult<AutoReply> {
        Coremail::set_auto_reply(self, view)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Matches {
    pub total: Option<i64>,
    pub rows: Vec<Row>,
    pub applicable: bool,
    pub folder: String,
    pub actions: Vec<hy_protocol::settings::Action>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Applied {
    pub done: usize,
    pub failed: usize,
}

/// 执行前的样子：文件夹、已读、星标。
type Before = HashMap<String, (String, bool, bool)>;

pub struct Rules {
    server: Arc<dyn RuleServer>,
    mail: Arc<Mail>,
    undo: Mutex<Option<Before>>,
}

impl std::fmt::Debug for Rules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rules").finish_non_exhaustive()
    }
}

impl Rules {
    pub fn new(server: Arc<dyn RuleServer>, mail: Arc<Mail>) -> Self {
        Self { server, mail, undo: Mutex::new(None) }
    }

    fn raw(&self) -> AppResult<Vec<Map<String, Value>>> {
        self.server.mail_rules()
    }

    pub fn rules(&self) -> AppResult<Vec<RuleView>> {
        Ok(self.raw()?.iter().map(rule_view).collect())
    }

    fn targets(&self) -> AppResult<(Vec<String>, Vec<String>)> {
        let mut folders: Vec<String> = lock(&self.mail.folders).iter().map(|f| f.id.clone()).collect();
        if folders.is_empty() {
            folders = self.mail.folders(true)?.into_iter().map(|f| f.id).collect();
        }
        let tags = self.mail.tags(true)?.tags.into_iter().map(|t| t.id).collect();
        Ok((folders, tags))
    }

    /// 新建（`rule_id` 为空）或修改。返回列表和保存后的 id。
    pub fn save(&self, rule: &RuleInput, rule_id: Option<&Value>) -> AppResult<(Vec<RuleView>, Value)> {
        let current = self.rules()?;
        if let Some(id) = rule_id
            && !current.iter().any(|r| &r.id == id && r.editable)
        {
            return Err(ErrorCode::RuleNotEditable.into());
        }
        let name = rule.name.trim();
        if current.iter().any(|r| r.name == name && Some(&r.id) != rule_id) {
            return Err(ErrorCode::RuleNameExists.into());
        }
        let (folders, tags) = self.targets()?;
        let server = rule_server(rule, &folders, &tags, rule_id)?;
        match rule_id {
            Some(_) => self.server.update_mail_rule(&server)?,
            None => self.server.add_mail_rule(server.as_object().ok_or(ErrorCode::InvalidRule)?)?,
        }
        let result = self.rules()?;
        let expected = rule_view(server.as_object().ok_or(ErrorCode::InvalidRule)?);
        let saved = result.iter().find(|r| r.name == name).filter(|r| same_rule(r, &expected)).map(|r| r.id.clone());
        let id = saved.ok_or_else(|| AppError::new(ErrorCode::RuleUnconfirmed))?;
        Ok((result, id))
    }

    fn known(&self, rule_id: &Value) -> AppResult<()> {
        if self.raw()?.iter().any(|r| r.get("id") == Some(rule_id)) {
            Ok(())
        } else {
            Err(ErrorCode::InvalidRule.into())
        }
    }

    pub fn set_enabled(&self, rule_id: &Value, enabled: bool) -> AppResult<Vec<RuleView>> {
        self.known(rule_id)?;
        self.server.set_mail_rule_disabled(rule_id, !enabled)?;
        let result = self.rules()?;
        if result.iter().find(|r| &r.id == rule_id).map(|r| r.enabled) != Some(enabled) {
            return Err(ErrorCode::RuleUnconfirmed.into());
        }
        Ok(result)
    }

    pub fn delete(&self, rule_id: &Value) -> AppResult<Vec<RuleView>> {
        self.known(rule_id)?;
        self.server.remove_mail_rule(rule_id)?;
        let result = self.rules()?;
        if result.iter().any(|r| &r.id == rule_id) {
            return Err(ErrorCode::RuleUnconfirmed.into());
        }
        Ok(result)
    }

    /// 上移（-1）或下移（+1）一位；规则从上到下执行。已在边上时不动。
    pub fn move_rule(&self, rule_id: &Value, step: i32) -> AppResult<Vec<RuleView>> {
        let current = self.rules()?;
        let mut order: Vec<Value> = current.iter().map(|r| r.id.clone()).collect();
        let i = order
            .iter()
            .position(|id| id == rule_id)
            .filter(|_| step == -1 || step == 1)
            .ok_or(ErrorCode::InvalidRule)?;
        let Some(j) = i.checked_add_signed(step as isize).filter(|j| *j < order.len()) else { return Ok(current) };
        self.server.move_mail_rule(rule_id, &order[j])?;
        order.swap(i, j);
        let result = self.rules()?;
        if result.iter().map(|r| &r.id).ne(order.iter()) {
            return Err(ErrorCode::RuleUnconfirmed.into());
        }
        Ok(result)
    }

    fn for_apply(&self, rule_id: &Value) -> AppResult<(RuleView, String, bool)> {
        let rule = self.rules()?.into_iter().find(|r| &r.id == rule_id).ok_or(ErrorCode::InvalidRule)?;
        let inbox = lock(&self.mail.folders)
            .iter()
            .find(|f| f.role == Some(FolderRole::Inbox))
            .map_or_else(|| "1".to_owned(), |f| f.id.clone());
        let applicable = rule.editable
            && !rule.actions.is_empty()
            && rule.actions.iter().all(|a| APPLY_ACTIONS.contains(&a.kind.as_str()));
        Ok((rule, inbox, applicable))
    }

    /// 服务器对不认识的规则 id 返回整个文件夹（analysis/rule-matches-shape-2026-10-26.json），
    /// 所以匹配数达到文件夹总数时不当作筛选结果。
    fn matches_page(&self, rule_id: &Value, inbox: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        let page = self.server.rule_matches(rule_id, inbox, offset, limit)?;
        let folder_total = self.mail.server.list_messages(inbox, 0, 1, &Mailbox::own())?.total;
        if let (Some(total), Some(all)) = (page.total, folder_total)
            && total > 0
            && total >= all
        {
            return Err(ErrorCode::RuleMatchUnverified.into());
        }
        Ok(page)
    }

    /// 规则现在匹配收件箱里多少封，以及最新的几封。
    pub fn matches(&self, rule_id: &Value, limit: i64) -> AppResult<Matches> {
        let (rule, inbox, applicable) = self.for_apply(rule_id)?;
        let page = self.matches_page(rule_id, &inbox, 0, limit.clamp(1, 100))?;
        let rows = page.items.iter().map(Row::from_summary).collect();
        Ok(Matches { total: page.total, rows, applicable, folder: inbox, actions: rule.actions })
    }

    /// 对收件箱里匹配的邮件（最多 500 封）执行规则的移动/已读/星标动作。
    pub fn apply(&self, rule_id: &Value) -> AppResult<Applied> {
        let (rule, inbox, applicable) = self.for_apply(rule_id)?;
        if !applicable {
            return Err(ErrorCode::RuleNotApplicable.into());
        }
        let mut rows: Vec<Row> = Vec::new();
        while rows.len() < RULE_APPLY_LIMIT {
            let offset = i64::try_from(rows.len()).unwrap_or(i64::MAX);
            let page = self.matches_page(rule_id, &inbox, offset, BATCH as i64)?;
            let got = page.items.len();
            rows.extend(page.items.iter().map(Row::from_summary));
            if got < BATCH || page.total.is_some_and(|t| i64::try_from(rows.len()).unwrap_or(i64::MAX) >= t) {
                break;
            }
        }
        rows.truncate(RULE_APPLY_LIMIT);
        if rows.is_empty() {
            return Ok(Applied::default());
        }
        self.mail.cache.put_summaries(&inbox, &rows, false).map_err(crate::read::stored)?;
        let before: Before =
            rows.iter().map(|r| (r.id.clone(), (r.fid.clone(), r.flag("read"), r.flag("flagged")))).collect();
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let mut failed: BTreeSet<String> = BTreeSet::new();
        for action in &rule.actions {
            let todo: Vec<String> = ids.iter().filter(|m| !failed.contains(*m)).cloned().collect();
            for chunk in todo.chunks(BATCH) {
                let outcome = match (action.kind.as_str(), &action.folder) {
                    ("move", Some(folder)) => self.mail.move_to(chunk, folder),
                    ("move", None) => Err(ErrorCode::InvalidRule.into()),
                    ("read", _) => self.mail.set_flags(chunk, Some(true), None),
                    _ => self.mail.set_flags(chunk, None, Some(true)),
                };
                match outcome {
                    Ok(o) => failed.extend(o.failed),
                    Err(_) => failed.extend(chunk.iter().cloned()),
                }
            }
        }
        let done: Before = before.into_iter().filter(|(m, _)| !failed.contains(m)).collect();
        let result = Applied { done: done.len(), failed: failed.len() };
        *lock(&self.undo) = Some(done);
        Ok(result)
    }

    /// 撤销上一次“对已有邮件执行”：文件夹、已读、星标恢复原样。
    pub fn undo_apply(&self) -> AppResult<usize> {
        let undo = lock(&self.undo).take().filter(|u| !u.is_empty()).ok_or(ErrorCode::OperationNotAllowed)?;
        let mut fids: Vec<&String> = undo.values().map(|(f, _, _)| f).collect();
        fids.sort_unstable();
        fids.dedup();
        for fid in fids {
            let back: Vec<String> = undo
                .iter()
                .filter(|(m, (f, _, _))| f == fid && self.mail.cache.summary(m).is_some_and(|r| &r.fid != fid))
                .map(|(m, _)| m.clone())
                .collect();
            for chunk in back.chunks(BATCH) {
                self.mail.move_to(chunk, fid)?;
            }
        }
        for (key, pick) in [("read", 0usize), ("flagged", 1)] {
            let ids: Vec<String> = undo
                .iter()
                .filter(|(m, (_, read, flagged))| {
                    let was = if pick == 0 { *read } else { *flagged };
                    !was && self.mail.cache.summary(m).is_some_and(|r| r.flag(key))
                })
                .map(|(m, _)| m.clone())
                .collect();
            for chunk in ids.chunks(BATCH) {
                if pick == 0 {
                    self.mail.set_flags(chunk, Some(false), None)?;
                } else {
                    self.mail.set_flags(chunk, None, Some(false))?;
                }
            }
        }
        Ok(undo.len())
    }

    pub fn auto_reply(&self) -> AppResult<AutoReply> {
        self.server.auto_reply()
    }

    /// 保存并读回核对（协议层完成校验与核对）。
    pub fn set_auto_reply(&self, view: &AutoReply) -> AppResult<AutoReply> {
        self.server.set_auto_reply(view)
    }
}
