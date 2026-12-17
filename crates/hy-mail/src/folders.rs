//! 文件夹树与共享邮箱命名空间。
//!
//! 共享（部门）邮箱的文件夹和邮件 id 写成 `fid@box`、`mid@box`（网页版自己的写法），
//! 所以它们在缓存里有自己的键，从不和本人邮件混在一起；对服务器则发裸 id 加 `mboxa`。

use hy_core::model::{Folder, FolderRole};
use hy_protocol::client::{Mailbox, SharedMailbox};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// 页面看到的文件夹。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderView {
    pub id: String,
    pub name: String,
    pub role: Option<FolderRole>,
    pub parent: Option<String>,
    pub system: bool,
    pub depth: usize,
    pub total: Option<i64>,
    pub unread: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<String>,
}

impl FolderView {
    /// 服务器文件夹 → 页面视图；共享邮箱的 id 和上级加上 `@box`。
    pub fn new(folder: &Folder, mailbox: Option<&str>) -> Self {
        let count = |key: &str| folder.counts.get(key).and_then(serde_json::Value::as_i64);
        let qualify = |id: &str| mailbox.map_or_else(|| id.to_owned(), |b| format!("{id}@{b}"));
        // 服务器不报角色的系统文件夹按固定 id 认（与原系统 SYSTEM_ROLES 一致）。
        let role = folder.role.or_else(|| FolderRole::system(&folder.remote_id));
        Self {
            id: qualify(&folder.remote_id),
            name: folder.name.clone(),
            role,
            parent: folder.parent.as_deref().map(qualify),
            system: folder.system || role.is_some(),
            depth: 0,
            total: count("messageCount"),
            unread: count("unreadMessageCount").unwrap_or(0),
            mailbox: mailbox.map(str::to_owned),
        }
    }

    /// 计入邮箱未读数的文件夹（不算已发送、垃圾、草稿等）。
    fn counts_unread(&self) -> bool {
        !matches!(
            self.role,
            Some(FolderRole::Sent | FolderRole::Trash | FolderRole::Drafts | FolderRole::Spam | FolderRole::Virus)
        )
    }
}

fn sort_key(f: &FolderView) -> (u8, bool, String) {
    let rank = match f.role {
        Some(FolderRole::Inbox) => 0,
        Some(FolderRole::Drafts) => 2,
        Some(FolderRole::Sent) => 3,
        Some(FolderRole::Spam) => 7,
        Some(FolderRole::Trash) => 8,
        Some(FolderRole::Virus) => 9,
        None => 5,
    };
    (rank, f.role.is_none(), f.name.clone())
}

/// 服务器文件夹按惯常顺序，自建文件夹排成树：子文件夹紧跟上级，带层级。
/// 上级成环时剩下的也排在最后，绝不隐藏任何文件夹。
pub fn ordered(folders: Vec<FolderView>) -> Vec<FolderView> {
    let ids: HashSet<&str> = folders.iter().map(|f| f.id.as_str()).collect();
    let mut children: HashMap<Option<&str>, Vec<&FolderView>> = HashMap::new();
    for f in &folders {
        let parent = f.parent.as_deref().filter(|p| ids.contains(p) && *p != f.id);
        children.entry(parent).or_default().push(f);
    }
    for list in children.values_mut() {
        list.sort_by_key(|f| sort_key(f));
    }
    let mut result = Vec::with_capacity(folders.len());
    let mut seen = HashSet::new();
    let mut stack: Vec<(Option<&str>, usize, usize)> = vec![(None, 0, 0)];
    // 迭代式深度优先（层级可能很深，不用递归）。
    while let Some((parent, depth, index)) = stack.pop() {
        let Some(f) = children.get(&parent).and_then(|list| list.get(index)) else { continue };
        stack.push((parent, depth, index + 1));
        if seen.insert(f.id.as_str()) {
            result.push(FolderView { depth, ..(*f).clone() });
            stack.push((Some(f.id.as_str()), depth + 1, 0));
        }
    }
    let rest: Vec<FolderView> = folders
        .iter()
        .filter(|f| !seen.contains(f.id.as_str()))
        .map(|f| FolderView { depth: 0, ..f.clone() })
        .collect();
    result.extend(rest);
    result
}

/// 一个共享邮箱：权限加它的文件夹。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedView {
    pub id: String,
    pub email: String,
    pub name: String,
    pub send: bool,
    pub rw: bool,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub recallable: bool,
    pub folders: Vec<FolderView>,
    #[serde(default, deserialize_with = "hy_core::stored::null_default")]
    pub unread: i64,
}

impl SharedView {
    pub fn new(info: &SharedMailbox, folders: Vec<FolderView>) -> Self {
        let mut view = Self {
            id: info.id.clone(),
            email: info.email.clone(),
            name: info.name.clone(),
            send: info.send,
            rw: info.rw,
            recallable: info.recallable,
            folders,
            unread: 0,
        };
        view.recount();
        view
    }

    pub fn recount(&mut self) {
        self.unread = self.folders.iter().filter(|f| f.counts_unread()).map(|f| f.unread).sum();
    }
}

/// 把页面上的 id 拆成服务器 id 和共享邮箱。只认当前共享给本人的邮箱。
/// 邮箱 id 可以互为后缀（`corp.com` 与 `ops@corp.com`），取最长的匹配。
pub fn locate<'a>(value: &str, shared: impl IntoIterator<Item = &'a str>) -> (String, Option<String>) {
    shared
        .into_iter()
        .filter_map(|b| {
            let remote = value.strip_suffix(b)?.strip_suffix('@')?;
            (!remote.is_empty()).then(|| (remote.to_owned(), b))
        })
        .max_by_key(|(_, b)| b.len())
        .map_or_else(|| (value.to_owned(), None), |(remote, b)| (remote, Some(b.to_owned())))
}

/// 共享邮箱 → 协议层的 `mboxa`。
/// 共享邮箱 → 协议层的 `mboxa`。不合法的邮箱 id 报错，绝不退回本人邮箱。
pub fn mailbox_arg(mailbox: Option<&str>) -> hy_core::error::AppResult<Mailbox> {
    mailbox.map_or_else(|| Ok(Mailbox::own()), |b| Mailbox::parse(&format!("@{b}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: &str, name: &str, role: Option<FolderRole>, parent: Option<&str>) -> FolderView {
        FolderView { id: id.into(), name: name.into(), role, parent: parent.map(Into::into), ..FolderView::default() }
    }

    #[test]
    fn system_folders_first_then_user_tree() {
        let got = ordered(vec![
            view("100", "项目", None, None),
            view("3", "已发送", Some(FolderRole::Sent), None),
            view("101", "子", None, Some("100")),
            view("1", "收件箱", Some(FolderRole::Inbox), None),
            view("4", "已删除", Some(FolderRole::Trash), None),
            view("102", "孙", None, Some("101")),
            view("99", "A", None, None),
        ]);
        let order: Vec<(&str, usize)> = got.iter().map(|f| (f.id.as_str(), f.depth)).collect();
        assert_eq!(order, [("1", 0), ("3", 0), ("99", 0), ("100", 0), ("101", 1), ("102", 2), ("4", 0)]);
    }

    #[test]
    fn parent_loops_never_hide_folders() {
        let got = ordered(vec![
            view("a", "a", None, Some("b")),
            view("b", "b", None, Some("a")),
            view("c", "c", None, Some("c")),
        ]);
        let mut ids: Vec<&str> = got.iter().map(|f| f.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a", "b", "c"]);
    }

    #[test]
    fn locate_only_known_mailboxes() {
        let shared = ["ops", "hr"];
        assert_eq!(locate("12@ops", shared), ("12".into(), Some("ops".into())));
        assert_eq!(locate("12@other", shared), ("12@other".into(), None));
        assert_eq!(locate("@ops", shared), ("@ops".into(), None));
        assert_eq!(locate("12", shared), ("12".into(), None));
        let overlapping = ["corp.com", "ops@corp.com"];
        assert_eq!(locate("1@ops@corp.com", overlapping), ("1".into(), Some("ops@corp.com".into())));
    }
}
