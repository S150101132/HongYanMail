//! 用户的项目清单里的一项（工作记忆、理解卡片、「关于我」共用的唯一定义）。

use serde::{Deserialize, Serialize};

/// 两级：项目（NG BOSS）和它的系统（BI、CRM…，parent 为所属项目）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    /// own（我负责）/ watch（我关注）。
    #[serde(default, deserialize_with = "crate::stored::null_default")]
    pub role: String,
    #[serde(default, deserialize_with = "crate::stored::null_default")]
    pub aliases: Vec<String>,
    /// 系统所属的项目；项目自己为空。
    #[serde(default, deserialize_with = "crate::stored::null_default")]
    pub parent: String,
    /// manual（手动添加）/ task（来自未完成任务的系统）。
    #[serde(default, deserialize_with = "crate::stored::null_default")]
    pub source: String,
}

impl Project {
    pub fn new(name: &str, role: &str, parent: &str) -> Self {
        Self { name: name.into(), role: role.into(), parent: parent.into(), ..Self::default() }
    }
}
