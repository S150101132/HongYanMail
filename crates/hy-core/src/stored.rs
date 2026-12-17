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

/// 与原系统 `json.dumps(value, ensure_ascii=False[, sort_keys=True])` 相同的文字（分隔符 `", "` 和 `": "`；
/// sort_keys 为 false 时按插入顺序）。用于要与原系统算出同一个哈希、或给模型同样文字的地方。
/// 浮点数按 serde_json 的写法，与 Python 的 repr 可能不同。
pub fn python_json(value: &serde_json::Value, sort_keys: bool) -> String {
    use serde_json::Value;
    let mut out = String::new();
    fn walk(v: &Value, out: &mut String, sort: bool) {
        match v {
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    walk(item, out, sort);
                }
                out.push(']');
            }
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                if sort {
                    keys.sort();
                }
                out.push('{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push_str(": ");
                    walk(&map[k], out, sort);
                }
                out.push('}');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    walk(value, &mut out, sort_keys);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn python_json_matches_the_original_dump() {
        // Python: json.dumps({'t': {'b': [1, '中\n"'], 'a': None}, 'm': '', 'v': 2}, ensure_ascii=False, sort_keys=True)
        let v = json!({"t": {"b": [1, "中\n\""], "a": null}, "m": "", "v": 2});
        assert_eq!(super::python_json(&v, true), r#"{"m": "", "t": {"a": null, "b": [1, "中\n\""]}, "v": 2}"#);
        assert_eq!(super::python_json(&v, false), r#"{"t": {"b": [1, "中\n\""], "a": null}, "m": "", "v": 2}"#);
    }
}
