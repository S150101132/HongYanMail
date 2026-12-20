//! 收件人组：有名字的一组人，每人是主送或抄送。只在本机加密缓存里（kv `recipient_groups`）。
//! 套用组只填写信窗口；加不加密仍按最终收件人决定。

use crate::Mail;
use crate::read::stored;
use hy_core::address::{is_address, parse_list};
use hy_core::{AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const GROUP_LIMIT: usize = 100;
pub const GROUP_MEMBERS: usize = 200;
const KEY: &str = "recipient_groups";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub name: String,
    pub email: String,
    /// "to" 或 "cc"
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub field: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub members: Vec<Member>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub modified: String,
}

/// 输入的一个成员：地址（可带名字）、名字、主送/抄送。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct MemberInput {
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub field: Option<String>,
}

/// 套用后的收件人和新加的人数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub added: usize,
}

fn clean(name: &str) -> String {
    name.replace(['"', '<', '>', '\\', '\r', '\n'], "").trim().chars().take(80).collect()
}

/// 检查并去重：同一地址只出现一次，主送优先于抄送。
pub fn members(input: &[MemberInput]) -> AppResult<Vec<Member>> {
    let mut out: Vec<Member> = Vec::new();
    for m in input.iter().take(GROUP_MEMBERS + 1) {
        let parsed = parse_list(&m.email);
        let (pname, email) = match parsed.as_slice() {
            [one] => (one.name.clone(), one.address.clone()),
            _ => return Err(ErrorCode::InvalidGroup.into()),
        };
        let field = m.field.clone().unwrap_or_else(|| "to".into());
        if !is_address(&email) || email.len() > 254 || !matches!(field.as_str(), "to" | "cc") {
            return Err(ErrorCode::InvalidGroup.into());
        }
        let name = clean(if m.name.is_empty() { &pname } else { &m.name });
        if let Some(kept) = out.iter_mut().find(|k| k.email.eq_ignore_ascii_case(&email)) {
            if field == "to" {
                kept.field = "to".into();
            }
            if kept.name.is_empty() {
                kept.name = name;
            }
            continue;
        }
        out.push(Member { name, email, field });
    }
    if out.is_empty() || out.len() > GROUP_MEMBERS {
        return Err(ErrorCode::InvalidGroup.into());
    }
    Ok(out)
}

impl Mail {
    pub fn recipient_groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = self.cache.get(KEY).unwrap_or_default();
        groups.sort_by_key(|g| g.name.to_lowercase());
        groups
    }

    /// 新建（没有 id）或替换。组名不区分大小写唯一。
    pub fn save_recipient_group(&self, id: Option<&str>, name: &str, input: &[MemberInput]) -> AppResult<Group> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 || name.contains(['\r', '\n']) {
            return Err(ErrorCode::InvalidGroup.into());
        }
        let members = members(input)?;
        let mut stored_groups: Vec<Group> = self.cache.get(KEY).unwrap_or_default();
        let index = match id {
            Some(id) => Some(stored_groups.iter().position(|g| g.id == id).ok_or(ErrorCode::GroupNotFound)?),
            None => None,
        };
        if stored_groups
            .iter()
            .enumerate()
            .any(|(i, g)| g.name.to_lowercase() == name.to_lowercase() && Some(i) != index)
        {
            return Err(ErrorCode::GroupExists.into());
        }
        if index.is_none() && stored_groups.len() >= GROUP_LIMIT {
            return Err(ErrorCode::GroupLimit.into());
        }
        let group = Group {
            id: index.map_or_else(|| hy_core::id::random_hex(16), |i| stored_groups[i].id.clone()),
            name: name.to_owned(),
            members,
            modified: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        };
        match index {
            Some(i) => stored_groups[i] = group.clone(),
            None => stored_groups.push(group.clone()),
        }
        self.cache.set(KEY, &stored_groups).map_err(stored)?;
        Ok(group)
    }

    pub fn delete_recipient_group(&self, id: &str) -> AppResult<Vec<Group>> {
        let mut groups: Vec<Group> = self.cache.get(KEY).unwrap_or_default();
        groups.retain(|g| g.id != id);
        self.cache.set(KEY, &groups).map_err(stored)?;
        Ok(self.recipient_groups())
    }

    /// 把组员加到写信窗口的收件人后面：主送进主送，抄送进抄送；信里已有的地址（含密送）不再加。
    pub fn apply_recipient_groups(
        &self,
        ids: &[String],
        to: &[String],
        cc: &[String],
        bcc: &[String],
    ) -> AppResult<Applied> {
        let groups: Vec<Group> = self.cache.get(KEY).unwrap_or_default();
        if ids.is_empty() || ids.iter().any(|i| !groups.iter().any(|g| &g.id == i)) {
            return Err(ErrorCode::GroupNotFound.into());
        }
        let mut seen: HashSet<String> =
            to.iter().chain(cc).chain(bcc).flat_map(|a| parse_list(a)).map(|m| m.address.to_lowercase()).collect();
        let (mut to, mut cc) = (to.to_vec(), cc.to_vec());
        let mut added = 0;
        for id in ids {
            let Some(group) = groups.iter().find(|g| &g.id == id) else { continue };
            for m in &group.members {
                if !seen.insert(m.email.to_lowercase()) {
                    continue;
                }
                let text = if m.name.is_empty() { m.email.clone() } else { format!("\"{}\" <{}>", m.name, m.email) };
                if m.field == "cc" {
                    cc.push(text)
                } else {
                    to.push(text)
                }
                added += 1;
            }
        }
        Ok(Applied { to, cc, added })
    }
}

impl Mail {
    /// 一封邮件的主送、抄送（去掉自己），做成收件人组的成员（“从这封邮件建组”）。
    pub fn message_recipients(&self, mid: &str, identities: &[String]) -> AppResult<Vec<Member>> {
        let doc = self.document(mid)?;
        let own: HashSet<String> = identities.iter().map(|i| i.to_lowercase()).collect();
        let input: Vec<MemberInput> = ["to", "cc"]
            .iter()
            .flat_map(|field| {
                let header = doc.doc.headers.get(*field).map(|v| v.join(", ")).unwrap_or_default();
                crate::view::people(&header).into_iter().map(move |p| (field, p))
            })
            .filter(|(_, p)| is_address(&p.email) && !own.contains(&p.email.to_lowercase()))
            .take(GROUP_MEMBERS)
            .map(|(field, p)| MemberInput { name: p.name, email: p.email, field: Some((*field).to_owned()) })
            .collect();
        if input.is_empty() { Ok(Vec::new()) } else { members(&input) }
    }
}
