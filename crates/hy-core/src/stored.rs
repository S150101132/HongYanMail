//! 读旧记录的 serde 辅助（唯一实现）：原系统 Python 写的 JSON 里，缺省字段常以 `null` 出现。

use serde::{Deserialize, Deserializer};

/// `null` 当作缺省值（serde 的 `default` 只管字段缺失，不管 `null`）。与 `#[serde(default)]` 一起用。
pub fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
