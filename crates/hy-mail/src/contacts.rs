//! 通讯录：公司目录（只读，缓存加密保存）、员工卡片、个人通讯录（服务器的 + 往来邮件里的人）、补全。
//!
//! 部门和员工的缓存键做了哈希，组织数据不以明文出现在键里。往来联系人只存在本机，
//! 不写回服务器通讯录（批量写难以撤回）。

use crate::manage::Own;
use crate::read::{Mail, OFFLINE, lock, stored};
use crate::view::people;
use base64::Engine;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::i18n::pick;
use hy_core::model::FolderRole;
use hy_protocol::client::Coremail;
use hy_protocol::directory::{Candidate, Department, Person, PersonDetails};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// 一个部门显示时最多汇总这么多个下级部门、这么多人；根（整个集团）不汇总，靠搜索。
pub const SUBTREE_DEPARTMENTS: usize = 25;
pub const SUBTREE_PEOPLE: usize = 3000;
pub const CONTACT_SCAN_PAGE: i64 = 100;
pub const CONTACT_SCAN_MAX: i64 = 3000;
/// 员工卡片一天刷新一次。
pub const PERSON_MAX_AGE: i64 = 24 * 3600;
pub const PUBLIC_GROUP: &str = "个人邮箱";
pub const PUBLIC_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "yahoo.com",
    "icloud.com",
    "me.com",
    "proton.me",
    "protonmail.com",
    "qq.com",
    "foxmail.com",
    "163.com",
    "126.com",
    "yeah.net",
    "sina.com",
    "sina.cn",
    "sohu.com",
    "aliyun.com",
    "139.com",
    "189.cn",
    "wo.cn",
];
const PERSON_FIELDS: [&str; 11] =
    ["name", "email", "dept", "title", "mobile", "phone", "fax", "address", "employeeNo", "office", "manager"];
/// 不当作联系人的自动发信地址：本地部分以这些词开头（后面是词边界）。
const AUTOMATED: &[&str] = &[
    "no_reply",
    "do_not_reply",
    "noreply",
    "no-reply",
    "donotreply",
    "do-not-reply",
    "do-notreply",
    "donot-reply",
    "mailer-daemon",
    "postmaster",
    "bounce",
    "bounces",
    "notification",
    "notifications",
    "newsletter",
    "alert",
    "alerts",
    "system",
];

/// 公司目录需要的服务器操作。
pub trait DirectoryServer: Send + Sync {
    fn match_contacts(&self, keyword: &str, limit: usize) -> AppResult<Vec<Candidate>>;
    fn directory_tree(&self) -> AppResult<Vec<Department>>;
    fn directory_members(&self, dn: &str) -> AppResult<(Vec<Person>, usize)>;
    fn person_details(&self, email: &str) -> AppResult<Option<PersonDetails>>;
    fn head_image(&self, uid: &str) -> AppResult<Option<Vec<u8>>>;
    fn personal_contacts(&self) -> AppResult<Vec<Candidate>>;
}

impl DirectoryServer for Coremail {
    fn match_contacts(&self, keyword: &str, limit: usize) -> AppResult<Vec<Candidate>> {
        Coremail::match_contacts(self, keyword, limit)
    }
    fn directory_tree(&self) -> AppResult<Vec<Department>> {
        Coremail::directory_tree(self)
    }
    fn directory_members(&self, dn: &str) -> AppResult<(Vec<Person>, usize)> {
        Coremail::directory_members(self, dn)
    }
    fn person_details(&self, email: &str) -> AppResult<Option<PersonDetails>> {
        Coremail::person_details(self, email)
    }
    fn head_image(&self, uid: &str) -> AppResult<Option<Vec<u8>>> {
        Coremail::head_image(self, uid)
    }
    fn personal_contacts(&self) -> AppResult<Vec<Candidate>> {
        Coremail::personal_contacts(self)
    }
}

/// 缓存的服务器数据和取得时间（与原系统 `{data, at}` 同格式）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stale<T> {
    pub data: T,
    pub at: i64,
    #[serde(skip_deserializing, default)]
    pub cached: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemberList {
    pub rows: Vec<Member>,
    pub total: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    #[serde(flatten)]
    pub person: Person,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Members {
    pub rows: Vec<Member>,
    pub total: usize,
    pub direct: usize,
    pub departments: usize,
    pub partial: bool,
    pub at: i64,
    pub cached: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub name: String,
    pub email: String,
    pub from_mail: bool,
    pub domain: String,
    pub company: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalContacts {
    pub rows: Vec<Contact>,
    pub at: Option<i64>,
    pub cached: bool,
    /// 还不知道属于哪家公司的域名（交给 AI 识别）。
    pub unknown: Vec<String>,
    pub scan_done: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Suggestion {
    pub name: String,
    pub email: String,
    pub source: &'static str,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ScanState {
    done: bool,
    offsets: HashMap<String, i64>,
}

#[derive(Clone, Debug)]
struct Recent {
    name: String,
    email: String,
    score: f64,
}

/// 邮箱地址的域名（小写），不像域名的返回空。
pub fn domain_of(email: &str) -> String {
    let domain = email.rsplit('@').next().unwrap_or("").trim().to_lowercase();
    let labels: Vec<&str> = domain.split('.').collect();
    let ok = labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    if ok { domain } else { String::new() }
}

fn automated(email: &str) -> bool {
    let local = email.split('@').next().unwrap_or("").to_lowercase();
    email.contains('@')
        && AUTOMATED
            .iter()
            .any(|w| local.strip_prefix(w).is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_alphanumeric())))
}

fn hashed(prefix: &str, value: &str) -> String {
    let digest: String = Sha256::digest(value.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}{}", &digest[..24])
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 头像：只接受真正的 PNG/JPEG/GIF，256 KB 以内。
fn image_uri(raw: &[u8]) -> String {
    if raw.is_empty() || raw.len() > 256 * 1024 {
        return String::new();
    }
    let kind = if raw.starts_with(b"\x89PNG\r\n") {
        "png"
    } else if raw.starts_with(b"\xff\xd8\xff") {
        "jpeg"
    } else if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        "gif"
    } else {
        return String::new();
    };
    format!("data:image/{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(raw))
}

pub struct Contacts {
    server: Arc<dyn DirectoryServer>,
    mail: Arc<Mail>,
    recent: Mutex<Option<(usize, HashMap<String, Recent>)>>,
}

impl std::fmt::Debug for Contacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Contacts").finish_non_exhaustive()
    }
}

impl Contacts {
    pub fn new(server: Arc<dyn DirectoryServer>, mail: Arc<Mail>) -> Self {
        Self { server, mail, recent: Mutex::new(None) }
    }

    /// 先看缓存（不刷新时），否则问服务器；离线时退回缓存。
    fn stale<T: Serialize + DeserializeOwned>(
        &self,
        key: &str,
        refresh: bool,
        fetch: impl FnOnce() -> AppResult<T>,
    ) -> AppResult<Stale<T>> {
        if let Some(mut c) = self.mail.cache.get::<Stale<T>>(key).filter(|_| !refresh) {
            c.cached = true;
            return Ok(c);
        }
        match fetch() {
            Ok(data) => {
                let value = Stale { data, at: now(), cached: false };
                self.mail.cache.set(key, &value).map_err(stored)?;
                Ok(value)
            }
            Err(e) if OFFLINE.contains(&e.code) => match self.mail.cache.get::<Stale<T>>(key) {
                Some(mut c) => {
                    c.cached = true;
                    Ok(c)
                }
                None => Err(e),
            },
            Err(e) => Err(e),
        }
    }

    pub fn directory(&self, refresh: bool) -> AppResult<Stale<Vec<Department>>> {
        self.stale("directory", refresh, || self.server.directory_tree())
    }

    fn department(&self, dn: &str, refresh: bool) -> AppResult<Stale<MemberList>> {
        self.stale(&hashed("members:", dn), refresh, || {
            let (rows, total) = self.server.directory_members(dn)?;
            Ok(MemberList { rows: rows.into_iter().map(|person| Member { person, unit: None }).collect(), total })
        })
    }

    /// dn 下面的每个部门和它相对 dn 的路径（取自缓存的组织树）；dn 是根时不汇总。
    fn subtree(&self, dn: &str) -> Vec<(String, String)> {
        let tree = self.mail.cache.get::<Stale<Vec<Department>>>("directory").map(|s| s.data).unwrap_or_default();
        if tree.iter().any(|n| n.id == dn) {
            return Vec::new();
        }
        fn find<'a>(nodes: &'a [Department], dn: &str) -> Option<&'a Department> {
            nodes.iter().find_map(|n| if n.id == dn { Some(n) } else { find(&n.children, dn) })
        }
        fn below(node: &Department, path: &[String], out: &mut Vec<(String, String)>) {
            for child in &node.children {
                let mut unit = path.to_vec();
                unit.push(child.name.clone());
                out.push((child.id.clone(), unit.join(" / ")));
                below(child, &unit, out);
            }
        }
        let mut out = Vec::new();
        if let Some(node) = find(&tree, dn) {
            below(node, &[], &mut out);
        }
        out
    }

    /// 部门的人。服务器只列部门自己的人，下级部门的人在这里逐个部门汇总，每行注明所在单位。
    pub fn members(&self, dn: &str, refresh: bool) -> AppResult<Members> {
        if dn.is_empty() || dn.chars().count() > 500 {
            return Err(ErrorCode::InvalidContact.into());
        }
        let own = self.department(dn, refresh)?;
        let subs = self.subtree(dn);
        let mut result = Members {
            rows: own.data.rows.clone(),
            total: own.data.total,
            direct: own.data.total,
            departments: subs.len(),
            partial: own.data.total > own.data.rows.len(),
            at: own.at,
            cached: own.cached,
        };
        let mut seen: HashSet<String> = result.rows.iter().map(|r| r.person.email.to_lowercase()).collect();
        for (id, unit) in subs.iter().take(SUBTREE_DEPARTMENTS) {
            let part = match self.department(id, refresh) {
                Ok(p) => p,
                Err(e) if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) => return Err(e),
                Err(_) => {
                    result.partial = true; // 其余照常显示，页面提示有缺。
                    continue;
                }
            };
            result.total += part.data.total;
            result.partial |= part.data.total > part.data.rows.len();
            result.cached &= part.cached;
            for r in part.data.rows {
                if seen.insert(r.person.email.to_lowercase()) {
                    if result.rows.len() < SUBTREE_PEOPLE {
                        result.rows.push(Member { unit: Some(unit.clone()), ..r });
                    } else {
                        result.partial = true;
                    }
                }
            }
        }
        result.partial |= subs.len() > SUBTREE_DEPARTMENTS;
        Ok(result)
    }

    /// 同事的目录信息和头像（缓存一天，键做哈希；不写日志）。目录里没有的返回 found=false。
    pub fn person(&self, email: &str, refresh: bool) -> AppResult<Map<String, Value>> {
        let email = email.trim();
        if email.is_empty() || email.len() > 254 || !email.contains('@') {
            return Err(ErrorCode::InvalidContact.into());
        }
        let key = hashed("person:", &email.to_lowercase());
        let fresh = self.mail.cache.get::<Stale<Value>>(&key).is_some_and(|c| now() - c.at < PERSON_MAX_AGE);
        let value = self.stale(&key, refresh || !fresh, || self.fetch_person(email))?;
        let mut out = value.data.as_object().cloned().unwrap_or_default();
        out.insert("at".into(), json!(value.at));
        out.insert("cached".into(), json!(value.cached));
        Ok(out)
    }

    fn fetch_person(&self, email: &str) -> AppResult<Value> {
        let Some(found) = self.server.person_details(email)? else {
            return Ok(json!({"found": false, "email": email}));
        };
        let source = serde_json::to_value(&found).unwrap_or(Value::Null);
        let mut out = Map::new();
        for k in PERSON_FIELDS {
            let v: String = source.get(k).and_then(Value::as_str).unwrap_or("").chars().take(500).collect();
            out.insert(k.into(), json!(v));
        }
        if out.get("email").and_then(Value::as_str).is_none_or(str::is_empty) {
            out.insert("email".into(), json!(email));
        }
        out.insert("found".into(), json!(true));
        let avatar = match found.uid.as_str() {
            "" => String::new(),
            uid => self.server.head_image(uid).ok().flatten().map(|b| image_uri(&b)).unwrap_or_default(),
        };
        out.insert("avatar".into(), json!(avatar));
        Ok(Value::Object(out))
    }

    /// 通讯录搜索框：全公司目录匹配。
    pub fn find_people(&self, query: &str) -> AppResult<Vec<Candidate>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        self.server.match_contacts(query, 20)
    }

    /// 往来邮件里认识的人：小写地址 → 名字（写信时给收件人配名字）。
    pub fn known_names(&self, own: &Own<'_>) -> HashMap<String, String> {
        self.recent(own).into_iter().filter(|(_, r)| !r.name.is_empty()).map(|(k, r)| (k, r.name)).collect()
    }

    /// 往来邮件里的人：发出的邮件看收件人（权重 3），收到的看发件人（权重 1），越近越靠前。
    fn recent(&self, own: &Own<'_>) -> HashMap<String, Recent> {
        let (count, entries) = self.mail.cache.addresses();
        if let Some((n, index)) = lock(&self.recent).as_ref()
            && *n == count
        {
            return index.clone();
        }
        let folders = lock(&self.mail.folders).clone();
        let mut sent: HashSet<String> =
            folders.iter().filter(|f| f.role == Some(FolderRole::Sent)).map(|f| f.id.clone()).collect();
        if sent.is_empty() {
            sent.insert("3".into());
        }
        let mut junk: HashSet<String> = folders
            .iter()
            .filter(|f| matches!(f.role, Some(FolderRole::Spam | FolderRole::Virus)))
            .map(|f| f.id.clone())
            .collect();
        junk.extend(["5".to_owned(), "6".to_owned()]); // 系统垃圾箱、病毒箱：文件夹列表还没加载时也排除。
        let mine: HashSet<String> = own.addresses.iter().map(|a| a.to_lowercase()).collect();
        let mut index: HashMap<String, Recent> = HashMap::new();
        for (from, to, fid, ts) in entries {
            if junk.contains(&fid) {
                continue;
            }
            let outgoing = sent.contains(&fid);
            for p in people(if outgoing { &to } else { &from }) {
                let key = p.email.to_lowercase();
                if !hy_core::address::is_address(&key) || mine.contains(&key) || automated(&key) {
                    continue;
                }
                let entry = index.entry(key).or_insert_with(|| Recent {
                    name: String::new(),
                    email: p.email.clone(),
                    score: 0.0,
                });
                if entry.name.is_empty() {
                    entry.name = p.name;
                }
                entry.score += if outgoing { 3.0 } else { 1.0 } + ts / 1e10;
            }
        }
        *lock(&self.recent) = Some((count, index.clone()));
        index
    }

    /// 写信补全：最近往来的人在前，不够时补公司目录（目录不可用时只给本地的）。
    pub fn suggest(&self, query: &str, limit: usize, own: &Own<'_>) -> Vec<Suggestion> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut local: Vec<Recent> = self
            .recent(own)
            .into_values()
            .filter(|c| c.email.to_lowercase().contains(&q) || c.name.to_lowercase().contains(&q))
            .collect();
        local.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut out: Vec<Suggestion> = local
            .into_iter()
            .take(limit)
            .map(|c| Suggestion { name: c.name, email: c.email, source: "recent" })
            .collect();
        if out.len() < limit
            && let Ok(found) = self.server.match_contacts(query.trim(), limit)
        {
            for p in found {
                let mine = own.addresses.iter().any(|a| a.trim().eq_ignore_ascii_case(p.email.trim()));
                if !mine && !out.iter().any(|s| s.email.eq_ignore_ascii_case(&p.email)) {
                    out.push(Suggestion { name: p.name, email: p.email, source: "directory" });
                }
            }
        }
        out.truncate(limit);
        out
    }

    /// 个人通讯录 = 服务器的个人通讯录 + 往来邮件里的人，按域名所属公司分组；同事（公司域名）不在这里。
    pub fn personal_contacts(&self, refresh: bool, own: &Own<'_>) -> PersonalContacts {
        let server = self.stale("pab", refresh, || self.server.personal_contacts()).ok();
        let hidden: HashSet<String> =
            self.mail.cache.get::<Vec<String>>("contactsHidden").unwrap_or_default().into_iter().collect();
        let mut found: HashMap<String, (String, String, bool)> = HashMap::new();
        for c in server.iter().flat_map(|s| s.data.iter()) {
            found.insert(c.email.to_lowercase(), (c.name.clone(), c.email.clone(), false));
        }
        for (key, c) in self.recent(own) {
            if !found.contains_key(&key) && !hidden.contains(&key) && !domain_of(&key).is_empty() && !automated(&key) {
                found.insert(key, (c.name, c.email, true));
            }
        }
        let internal: Vec<String> = own.internal_domains.iter().map(|d| d.to_lowercase()).collect();
        let companies: HashMap<String, String> = self.mail.cache.get("contactCompanies").unwrap_or_default();
        let mut unknown: Vec<String> = Vec::new();
        let mut rows: Vec<Contact> = found
            .into_iter()
            .filter(|(k, _)| {
                let d = domain_of(k);
                !internal.iter().any(|i| d == *i || d.ends_with(&format!(".{i}")))
            })
            .map(|(_, (name, email, from_mail))| {
                let domain = domain_of(&email);
                let public = PUBLIC_DOMAINS.contains(&domain.as_str());
                let company = companies.get(&domain).cloned().unwrap_or_else(|| {
                    if public {
                        PUBLIC_GROUP.to_owned()
                    } else if domain.is_empty() {
                        pick("其他", "Other").to_owned()
                    } else {
                        domain.clone()
                    }
                });
                if !domain.is_empty() && !public && !companies.contains_key(&domain) && !unknown.contains(&domain) {
                    unknown.push(domain.clone());
                }
                Contact { name, email, from_mail, domain, company }
            })
            .collect();
        let mut sizes: HashMap<String, usize> = HashMap::new();
        for r in &rows {
            *sizes.entry(r.company.clone()).or_default() += 1;
        }
        rows.sort_by_key(|r| {
            let label = if r.name.is_empty() { &r.email } else { &r.name };
            (
                r.company == PUBLIC_GROUP,
                std::cmp::Reverse(sizes[&r.company]),
                r.company.to_lowercase(),
                label.to_lowercase(),
            )
        });
        unknown.sort();
        let scan_done = self.mail.cache.get::<ScanState>("contactsScan").is_some_and(|s| s.done);
        PersonalContacts {
            rows,
            at: server.as_ref().map(|s| s.at),
            cached: server.as_ref().is_some_and(|s| s.cached),
            unknown,
            scan_done,
        }
    }

    /// 往来联系人扫描的一步：读下一个还没读完的文件夹的一页（只读）。页面反复调用，中断后接着扫。
    pub fn scan_step(&self) -> AppResult<bool> {
        let mut state: ScanState = self.mail.cache.get("contactsScan").unwrap_or_default();
        let folders = lock(&self.mail.folders).clone();
        for folder in &folders {
            let offset = state.offsets.get(&folder.id).copied().unwrap_or(0);
            if hy_core::conversation::is_skipped_role(folder.role.map(|r| r.as_str())) || offset < 0 {
                continue;
            }
            let page = self.mail.messages(&folder.id, offset, CONTACT_SCAN_PAGE, false)?;
            let next = offset + CONTACT_SCAN_PAGE;
            state.offsets.insert(folder.id.clone(), if page.more && next < CONTACT_SCAN_MAX { next } else { -1 });
            self.mail.cache.set("contactsScan", &state).map_err(stored)?;
            return Ok(false);
        }
        if !folders.is_empty() {
            state.done = true;
            self.mail.cache.set("contactsScan", &state).map_err(stored)?;
        }
        Ok(true)
    }

    /// 把一批域名归到一家公司（用户改名优先于 AI 的识别）。
    pub fn rename_company(&self, domains: &[String], company: &str, own: &Own<'_>) -> AppResult<PersonalContacts> {
        let company = company.split_whitespace().collect::<Vec<_>>().join(" ");
        if company.is_empty()
            || company.chars().count() > 60
            || domains.is_empty()
            || domains.iter().any(String::is_empty)
        {
            return Err(ErrorCode::InvalidContact.into());
        }
        let mut companies: HashMap<String, String> = self.mail.cache.get("contactCompanies").unwrap_or_default();
        for d in domains {
            let d = d.trim().to_lowercase();
            if d.is_empty() {
                return Err(ErrorCode::InvalidContact.into());
            }
            companies.insert(d, company.clone());
        }
        self.mail.cache.set("contactCompanies", &companies).map_err(stored)?;
        Ok(self.personal_contacts(false, own))
    }

    /// 把往来联系人从列表拿掉或放回；以后的邮件不会再把他加回来。
    pub fn set_hidden(&self, email: &str, hidden: bool, own: &Own<'_>) -> AppResult<PersonalContacts> {
        let key = email.trim().to_lowercase();
        if !key.contains('@') || key.len() > 254 {
            return Err(AppError::new(ErrorCode::InvalidContact));
        }
        let mut stored_list: Vec<String> = self
            .mail
            .cache
            .get::<Vec<String>>("contactsHidden")
            .unwrap_or_default()
            .into_iter()
            .filter(|k| *k != key)
            .collect();
        if hidden {
            stored_list.push(key);
        }
        self.mail.cache.set("contactsHidden", &stored_list).map_err(stored)?;
        Ok(self.personal_contacts(false, own))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_and_automated_senders() {
        assert_eq!(domain_of("A@Mail.Example.COM"), "mail.example.com");
        assert_eq!(domain_of("bad@localhost"), "");
        assert!(automated("no_reply@x.com") && automated("noreply_bot@x.com"));
        assert!(automated("no-reply@x.com") && automated("Notifications.bot@x.com") && automated("system@x.com"));
        assert!(!automated("ecosystem@x.com") && !automated("systematic@x.com") && !automated("li@x.com"));
        assert_eq!(hashed("members:", "a").len(), "members:".len() + 24);
        assert!(image_uri(b"GIF89a....").starts_with("data:image/gif;base64,"));
        assert_eq!(image_uri(b"<svg>"), "");
    }
}
