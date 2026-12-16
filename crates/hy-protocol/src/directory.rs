//! 通讯录：公司组织树、部门成员、员工卡片、头像、个人通讯录、收件人补全。全部只读。

use crate::client::Coremail;
use crate::transport::Func;
use hy_core::{AppError, AppResult, ErrorCode};
use serde::Serialize;
use serde_json::{Value, json};

/// 组织树节点。`id` 是 webmail 为任意深度部门构造的 dn：`<根 id>/<部门 id>`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Department {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub children: Vec<Department>,
}

/// 通讯录里的一个人。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub title: String,
    /// 根在前的部门路径，以 ` / ` 连接。
    pub dept: String,
}

/// 员工卡片（部署只开放部分属性；索取未开放属性会让整个调用 FA_FORBIDDEN，2026-10-18 实测）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PersonDetails {
    pub name: String,
    pub title: String,
    pub mobile: String,
    pub phone: String,
    pub fax: String,
    pub address: String,
    pub email: String,
    pub dept: String,
    pub uid: String,
}

/// 补全候选。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Candidate {
    pub name: String,
    pub email: String,
}

const DIRECTORY_PAGE: usize = 1000;
const DIRECTORY_CAP: usize = 2000;

fn invalid() -> AppError {
    AppError::new(ErrorCode::InvalidResponse)
}

fn plain(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(items)) => {
            items.iter().map(|x| plain(Some(x))).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
        }
        _ => String::new(),
    }
}

fn email_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|e| e.contains('@')).map(str::to_owned)
}

fn node_id(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn build(nodes: Option<&Value>, root: &str, depth: usize) -> Vec<Department> {
    nodes
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| {
                    let id = node_id(n.get("id")).filter(|id| !id.contains('/'))?;
                    let children = if depth < 10 { build(n.get("ou"), root, depth + 1) } else { Vec::new() };
                    Some(Department { id: format!("{root}/{id}"), name: plain(n.get("name")), children })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 部门路径：服务器有时把根写在最后，统一为根在前。
fn dept_path(location: &str, root_name: Option<&str>) -> String {
    let mut parts: Vec<&str> = location.split('/').filter(|p| !p.is_empty()).collect();
    if root_name.is_some_and(|r| parts.last() == Some(&r)) {
        parts.reverse();
    }
    parts.join(" / ")
}

impl Coremail {
    /// 收件人补全（公司通讯录 `oab:autoMatch`，2026-10-17 只读实测）。
    pub fn match_contacts(&self, keyword: &str, limit: usize) -> AppResult<Vec<Candidate>> {
        let keyword = keyword.trim();
        if keyword.is_empty() || keyword.chars().count() > 100 {
            return Ok(Vec::new());
        }
        let response = self.read_call(Func::OabAutoMatch, &json!({"keyword": keyword, "limit": limit.clamp(1, 20)}))?;
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        Ok(rows
            .iter()
            .filter_map(|r| Some(Candidate { name: plain(r.get("true_name")), email: email_of(r.get("email"))? }))
            .collect())
    }

    /// 组织树（一个根、三级部门，id 不含斜杠；2026-10-18 实测）。
    pub fn directory_tree(&self) -> AppResult<Vec<Department>> {
        let response = self.read_call(Func::OabDirectories, &json!({}))?;
        let roots = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        Ok(roots
            .iter()
            .filter_map(|r| {
                let id = node_id(r.get("id"))?;
                Some(Department { children: build(r.get("ou"), &id, 1), id, name: plain(r.get("name")) })
            })
            .collect())
    }

    /// 目录根部门名（一次登录内不变，缓存到 `close()`）。
    fn root_name(&self) -> AppResult<Option<String>> {
        if let Some(cached) = self.cached_root_name() {
            return Ok(Some(cached));
        }
        let name = self.directory_tree()?.first().map(|r| r.name.clone());
        if let Some(n) = &name {
            self.cache_root_name(n.clone());
        }
        Ok(name)
    }

    /// 一个部门自己的人（不含下级部门），以及服务器报告的部门总人数。
    pub fn directory_members(&self, dn: &str) -> AppResult<(Vec<Person>, usize)> {
        if dn.is_empty() || dn.chars().count() > 500 {
            return Err(ErrorCode::InvalidContact.into());
        }
        let mut rows: Vec<Value> = Vec::new();
        let mut total = None;
        while rows.len() < DIRECTORY_CAP {
            let payload = json!({"dn": dn, "returnAttrs": ["@id", "@type", "true_name", "email", "duty", "@location"],
                                 "start": rows.len(), "limit": DIRECTORY_PAGE});
            let response = self.read_call(Func::OabList, &payload)?;
            let page = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
            if let Some(t) = response.get("total").and_then(Value::as_u64) {
                total = usize::try_from(t).ok();
            }
            rows.extend(page.iter().filter(|r| r.is_object()).cloned());
            if page.len() < DIRECTORY_PAGE || total.is_some_and(|t| rows.len() >= t) {
                break;
            }
        }
        let root = self.root_name()?;
        let people: Vec<Person> = rows
            .iter()
            .filter_map(|r| {
                Some(Person {
                    email: email_of(r.get("email"))?,
                    name: plain(r.get("true_name")),
                    title: plain(r.get("duty")),
                    dept: dept_path(r.get("@location").and_then(Value::as_str).unwrap_or(""), root.as_deref()),
                })
            })
            .collect();
        let count = total.unwrap_or(people.len());
        Ok((people, count))
    }

    /// 同事卡片（`oab:get forEmail`，按地址精确匹配）；没有时为 `None`。
    pub fn person_details(&self, email: &str) -> AppResult<Option<PersonDetails>> {
        if !email.contains('@') || email.chars().count() > 254 {
            return Err(ErrorCode::InvalidContact.into());
        }
        let attrs = [
            "@id",
            "email",
            "@location",
            "true_name",
            "duty",
            "mobile_number",
            "company_phone",
            "fax_number",
            "address",
        ];
        let response =
            self.read_call(Func::OabGet, &json!({"list": [email], "returnAttrs": attrs, "forEmail": true}))?;
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        let wanted = email.to_lowercase();
        let Some(row) = rows.iter().find(|r| email_of(r.get("email")).is_some_and(|e| e.to_lowercase() == wanted))
        else {
            return Ok(None);
        };
        let root = self.root_name()?;
        Ok(Some(PersonDetails {
            name: plain(row.get("true_name")),
            title: plain(row.get("duty")),
            mobile: plain(row.get("mobile_number")),
            phone: plain(row.get("company_phone")),
            fax: plain(row.get("fax_number")),
            address: plain(row.get("address")),
            email: email_of(row.get("email")).unwrap_or_default(),
            dept: dept_path(&plain(row.get("@location")), root.as_deref()),
            uid: plain(row.get("@id")),
        }))
    }

    /// 头像字节；服务器答 JSON/HTML 或空表示没有头像（部署上实测全部为空）。
    pub fn head_image(&self, uid: &str) -> AppResult<Option<Vec<u8>>> {
        if uid.is_empty() || uid.chars().count() > 200 {
            return Ok(None);
        }
        let raw = self.session().get_raw(Func::OabHeadImage, &[("uid", uid)])?;
        let first = raw.iter().find(|b| !b.is_ascii_whitespace());
        Ok(if matches!(first, None | Some(b'{' | b'<')) { None } else { Some(raw) })
    }

    /// 个人通讯录（`pab:searchContacts {}`，2026-10-18 实测）。
    pub fn personal_contacts(&self) -> AppResult<Vec<Candidate>> {
        let response = self.read_call(Func::PabSearch, &json!({}))?;
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        Ok(rows
            .iter()
            .filter_map(|r| Some(Candidate { name: plain(r.get("FN")), email: email_of(r.get("EMAIL;PREF"))? }))
            .collect())
    }

    /// 账号的显示名（`true_name`）。
    pub fn display_name(&self) -> AppResult<String> {
        let response = self.read_call(Func::GetAttrs, &json!({"optionalAttrIds": ["true_name"]}))?;
        Ok(plain(response.get("var").and_then(|v| v.get("true_name"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dept_path_puts_root_first() {
        assert_eq!(dept_path("网络部/NG项目/浪潮", Some("浪潮")), "浪潮 / NG项目 / 网络部");
        assert_eq!(dept_path("浪潮/NG项目", Some("浪潮")), "浪潮 / NG项目");
        assert_eq!(dept_path("", None), "");
    }

    #[test]
    fn tree_ids_are_root_prefixed_and_slash_free() {
        let ou = json!([{"id":"a","name":"A","ou":[{"id":"b","name":"B"}]},{"id":"x/y","name":"bad"}]);
        let tree = build(Some(&ou), "r", 1);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].id, "r/a");
        assert_eq!(tree[0].children[0].id, "r/b");
    }
}
