//! 邮件操作的分派（原 backend 的 set_flags … respond_invitation）：参数取法和回复形状与原系统相同。
//! 一封（字符串 id）和多封（id 列表）的回复形状不同，界面两种都用。

use crate::{Account, App, Args, invalid, to_value};
use hy_core::error::AppResult;
use hy_core::model::FolderRole;
use hy_core::search::SearchFilters;
use hy_mail::manage::{Own, SenderList};
use serde_json::{Map, Value, json};

/// 服务器执行的搜索条件（协议层 SEARCH_FILTERS，排好序）。
const SERVER_FILTERS: [&str; 10] =
    ["attachment", "flagged", "folder", "from", "scope", "since", "to", "unread", "until", "with"];
const MAIL_ACTIONS: [&str; 24] = [
    "setFlags",
    "move",
    "delete",
    "markAllRead",
    "reportSpam",
    "purge",
    "emptyFolder",
    "createFolder",
    "renameFolder",
    "deleteFolder",
    "senderLists",
    "addSenders",
    "removeSender",
    "searchLocal",
    "searchServer",
    "threadCounts",
    "thread",
    "prefetch",
    "tags",
    "saveTag",
    "deleteTag",
    "tagMessages",
    "tagView",
    "respondInvitation",
];

/// 一个 id 或一组 id；第二项说是不是单个。
fn ids(value: Option<&Value>) -> AppResult<(Vec<String>, bool)> {
    match value {
        Some(Value::String(s)) => Ok((vec![s.clone()], true)),
        Some(Value::Array(items)) => {
            Ok((items.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect(), false))
        }
        None | Some(Value::Null) => Ok((Vec::new(), false)),
        _ => Err(invalid()),
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
        .collect()
}

fn filters(value: Option<&Value>) -> AppResult<SearchFilters> {
    match value {
        None | Some(Value::Null) => Ok(SearchFilters::default()),
        Some(v) => SearchFilters::parse(v),
    }
}

impl App {
    fn folders_result(&self, account: &Account, extra: Value) -> AppResult<Value> {
        let mut out = extra.as_object().cloned().unwrap_or_default();
        out.insert("folders".into(), to_value(account.mail.folders(true)?)?);
        out.insert("shared".into(), to_value(account.mail.shared_mailboxes(false)?)?);
        Ok(Value::Object(out))
    }

    fn own(&self, account: &Account) -> (Vec<String>, Vec<String>) {
        let mut addresses = crate::guard(&account.identity).0.clone();
        addresses.push(account.username.clone());
        (addresses, self.internal_domains())
    }

    /// 邮件操作；不是邮件操作时 None。
    pub(crate) fn mail_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if method == "searchCapabilities" {
            return Ok(Some(json!({"server": SERVER_FILTERS})));
        }
        if !MAIL_ACTIONS.contains(&method) {
            return Ok(None);
        }
        let a = Args(params);
        let account = self.account()?;
        let account = &*account;
        let mail = &account.mail;
        let value = match method {
            "setFlags" => {
                let (list, single) = ids(params.get("mid"))?;
                let (read, flagged) = (a.opt_bool("read")?, a.opt_bool("flagged")?);
                let outcome = mail.set_flags(&list, read, flagged)?;
                let mut flags = Map::new();
                for (k, v) in [("read", read), ("flagged", flagged)] {
                    if let Some(v) = v {
                        flags.insert(k.into(), json!(v));
                    }
                }
                if single {
                    Value::Object(flags)
                } else {
                    let mut out = to_value(outcome)?;
                    out["flags"] = Value::Object(flags);
                    out
                }
            }
            "move" => {
                let (list, single) = ids(params.get("mid"))?;
                let outcome = mail.move_to(&list, &a.str_or("folder_id", "")?)?;
                if single { json!(true) } else { to_value(outcome)? }
            }
            "delete" => {
                let (list, single) = ids(params.get("mid"))?;
                let outcome = mail.delete(&list)?;
                if single { json!(true) } else { to_value(outcome)? }
            }
            "markAllRead" => {
                let outcome = mail.mark_all_read(&a.str_or("folder_id", "")?)?;
                self.folders_result(
                    account,
                    json!({"done": outcome.done.len(), "failed": outcome.failed.len(), "ids": outcome.done}),
                )?
            }
            "reportSpam" => {
                let (list, _) = ids(params.get("ids"))?;
                let (addresses, domains) = self.own(account);
                let own = Own { addresses: &addresses, internal_domains: &domains };
                to_value(mail.report_spam(&list, a.bool_or("spam", true)?, a.bool_or("block", false)?, &own)?)?
            }
            "purge" => to_value(mail.purge(&ids(params.get("ids"))?.0)?)?,
            "emptyFolder" => {
                let removed = mail.empty_folder(&a.str_or("folder_id", "")?)?;
                self.folders_result(account, json!({"removed": removed}))?
            }
            "createFolder" => {
                let parent = match params.get("parent") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_str().map_or_else(|| v.to_string(), str::to_owned)),
                };
                let id = mail.create_folder(a.str("name")?, parent.as_deref())?;
                self.folders_result(account, json!({"id": id}))?
            }
            "renameFolder" => {
                mail.rename_folder(&a.str_or("folder_id", "")?, a.str("name")?)?;
                self.folders_result(account, json!({}))?
            }
            "deleteFolder" => {
                let empty_to = match a.str_or("mail", "trash")?.as_str() {
                    "trash" => Some(FolderRole::Trash),
                    "inbox" => Some(FolderRole::Inbox),
                    _ => None,
                };
                let moved = mail.delete_folder(&a.str_or("folder_id", "")?, empty_to)?;
                self.folders_result(account, json!({"moved": moved}))?
            }
            "senderLists" => to_value(mail.sender_lists()?)?,
            "addSenders" => {
                let (addresses, domains) = self.own(account);
                let own = Own { addresses: &addresses, internal_domains: &domains };
                to_value(mail.add_senders(SenderList::parse(a.str("kind")?)?, &strings(params.get("values")), &own)?)?
            }
            "removeSender" => to_value(mail.remove_sender(SenderList::parse(a.str("kind")?)?, a.str("value")?)?)?,
            "searchLocal" => to_value(mail.search_local(&a.str_or("query", "")?, &filters(params.get("filters"))?))?,
            "searchServer" => {
                let mut out = to_value(mail.search_server(
                    &a.str_or("query", "")?,
                    a.int_or("offset", 0)?,
                    &filters(params.get("filters"))?,
                )?)?;
                out["local"] = json!([]); // 协议层支持全部条件：没有只在本机筛的。
                out
            }
            "threadCounts" => {
                to_value(mail.thread_counts(&strings(params.get("ids")).into_iter().take(500).collect::<Vec<_>>()))?
            }
            "thread" => to_value(mail.thread(a.str("mid")?)?)?,
            "prefetch" => {
                // 后台预取从不登录，失败都吞掉。
                let limit = usize::try_from(a.int_or("limit", 12)?).unwrap_or(0);
                json!(if self.online.signed_in() { mail.prefetch(&strings(params.get("ids")), limit) } else { 0 })
            }
            "tags" => to_value(mail.tags(a.bool_or("refresh", true)?)?)?,
            "saveTag" => {
                let tag_id = params.get("tag_id").and_then(Value::as_str);
                let (tags, saved) = mail.save_tag(a.str("name")?, a.str("color")?, tag_id)?;
                let mut out = to_value(tags)?;
                out["saved"] = json!(saved);
                out
            }
            "deleteTag" => to_value(mail.delete_tag(a.str("tag_id")?)?)?,
            "tagMessages" => {
                let (list, _) = ids(params.get("ids"))?;
                let (add, remove) = (strings(params.get("add")), strings(params.get("remove")));
                mail.tag_messages(&list, &add, &remove)?;
                json!({"ids": list, "add": add, "remove": remove})
            }
            "tagView" => to_value(mail.tag_view(a.str("tag_id")?, a.int_or("offset", 0)?)?)?,
            "respondInvitation" => {
                mail.respond_invitation(a.str("mid")?, a.str("answer")?)?;
                json!(true)
            }
            _ => unreachable!("listed in MAIL_ACTIONS"),
        };
        Ok(Some(value))
    }
}
