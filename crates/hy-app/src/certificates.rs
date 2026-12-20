//! 本人的 S/MIME 证书（原 `unlock_certificate` / `forget_certificate` / `certificate_status`）：解锁的只在内存；
//! 选择「记住」的路径和密码以 DPAPI 加密存在 `certificate.bin`（版本 2，兼容只有一项的旧格式），启动时自动解锁。

use chrono::Utc;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_crypto::service::CryptoService;
use hy_vault::Protector;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq)]
pub struct Remembered {
    pub path: String,
    pub password: String,
    pub fingerprint: String,
}

impl std::fmt::Debug for Remembered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remembered")
            .field("path", &self.path)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

/// Windows 的 `os.path.normcase(os.path.normpath(p))`：比较路径用。
pub fn norm(path: &str) -> String {
    let unified = path.replace('/', "\\").to_lowercase();
    let (prefix, rest) = match unified.find(":\\") {
        Some(i) => (unified[..i + 2].to_owned(), unified[i + 2..].to_owned()),
        None => (String::new(), unified),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("{prefix}{}", parts.join("\\"))
}

fn name_of(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub struct Certificates<'a> {
    pub file: PathBuf,
    pub protector: &'a dyn Protector,
    pub crypto: &'a CryptoService,
}

impl std::fmt::Debug for Certificates<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificates").field("file", &self.file).finish_non_exhaustive()
    }
}

impl Certificates<'_> {
    pub fn remembered(&self) -> Vec<Remembered> {
        let Some(raw) = std::fs::read(&self.file)
            .ok()
            .and_then(|b| self.protector.unprotect(&b).ok())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return Vec::new();
        };
        let items = match &raw {
            Value::Object(m) if m.get("version") == Some(&json!(2)) && m.get("items").is_some_and(Value::is_array) => {
                m["items"].as_array().cloned().unwrap_or_default()
            }
            Value::Object(m) if m.contains_key("path") => vec![raw.clone()],
            _ => return Vec::new(),
        };
        items
            .iter()
            .filter_map(|item| {
                let path = item.get("path").and_then(Value::as_str).filter(|p| !p.trim().is_empty())?;
                let text = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                Some(Remembered { path: path.to_owned(), password: text("password"), fingerprint: text("fingerprint") })
            })
            .collect()
    }

    fn save(&self, items: &[Remembered]) -> AppResult<()> {
        let failed = || AppError::new(ErrorCode::LocalStorageUnavailable);
        if items.is_empty() {
            return match std::fs::remove_file(&self.file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed()),
                _ => Ok(()),
            };
        }
        let list: Vec<Value> = items
            .iter()
            .map(|i| json!({"path": i.path, "password": i.password, "fingerprint": i.fingerprint}))
            .collect();
        let record = serde_json::to_vec(&json!({"version": 2, "items": list})).map_err(|_| failed())?;
        let sealed = self.protector.protect(&record).map_err(|_| failed())?;
        std::fs::write(&self.file, sealed).map_err(|_| failed())
    }

    fn open(&self, path: &str, password: &str) -> AppResult<String> {
        let data = std::fs::read(path).map_err(|_| AppError::new(ErrorCode::CertFileUnavailable))?;
        Ok(self.crypto.unlock_bytes(&data, password, path, Utc::now())?.fingerprint)
    }

    /// 解锁一张证书；remember 时记下路径和密码（同一张或同一路径的旧记录替换掉）。
    pub fn unlock(&self, path: &str, password: &str, remember: bool) -> AppResult<()> {
        let fingerprint = self.open(path, password)?;
        let key = norm(path);
        let mut items: Vec<Remembered> = self
            .remembered()
            .into_iter()
            .filter(|i| !((!i.fingerprint.is_empty() && i.fingerprint == fingerprint) || norm(&i.path) == key))
            .collect();
        if remember {
            items.push(Remembered { path: path.to_owned(), password: password.to_owned(), fingerprint });
        }
        self.save(&items)
    }

    /// 启动时解锁记住的证书；移走的文件或改过的密码不影响其他证书。
    pub fn auto_unlock(&self) {
        let entries = self.crypto.unlocked_entries(Utc::now());
        let mut fingerprints: Vec<String> = entries.iter().map(|e| e.fingerprint.clone()).collect();
        let mut paths: Vec<String> = entries.iter().filter(|e| !e.source.is_empty()).map(|e| norm(&e.source)).collect();
        for item in self.remembered() {
            let key = norm(&item.path);
            if (!item.fingerprint.is_empty() && fingerprints.contains(&item.fingerprint)) || paths.contains(&key) {
                continue;
            }
            if let Ok(fp) = self.open(&item.path, &item.password) {
                fingerprints.push(fp);
                paths.push(key);
            }
        }
    }

    /// 忘记一张（按指纹或路径）或全部证书：锁上并删去记住的记录。
    pub fn forget(&self, fingerprint: Option<&str>, path: Option<&str>) -> AppResult<()> {
        let (fingerprint, path) = (fingerprint.filter(|f| !f.is_empty()), path.filter(|p| !p.is_empty()));
        if fingerprint.is_none() && path.is_none() {
            self.crypto.lock();
            return self.save(&[]);
        }
        let mut matched: Vec<String> = path.map(norm).into_iter().collect();
        for entry in self.crypto.unlocked_entries(Utc::now()) {
            let entry_path = if entry.source.is_empty() { String::new() } else { norm(&entry.source) };
            match fingerprint {
                Some(fp) if entry.fingerprint == fp => {
                    if !entry_path.is_empty() {
                        matched.push(entry_path);
                    }
                }
                None if !entry_path.is_empty() && matched.contains(&entry_path) => {
                    self.crypto.remove(&entry.fingerprint);
                }
                _ => {}
            }
        }
        if let Some(fp) = fingerprint {
            self.crypto.remove(fp);
        }
        let remaining: Vec<Remembered> = self
            .remembered()
            .into_iter()
            .filter(|i| !(fingerprint.is_some_and(|fp| i.fingerprint == fp) || matched.contains(&norm(&i.path))))
            .collect();
        self.save(&remaining)
    }

    /// 设置页和写信页看到的证书状态。
    pub fn status(&self) -> Value {
        let remembered = self.remembered();
        let rem_fps: Vec<&str> =
            remembered.iter().filter(|i| !i.fingerprint.is_empty()).map(|i| i.fingerprint.as_str()).collect();
        let rem_paths: Vec<String> = remembered.iter().map(|i| norm(&i.path)).collect();
        let now = Utc::now();
        let entries = self.crypto.unlocked_entries(now);
        let day = |d: chrono::DateTime<Utc>| d.format("%Y-%m-%d").to_string();
        let mut fps = Vec::new();
        let mut paths = Vec::new();
        let certificates: Vec<Value> = entries
            .iter()
            .map(|e| {
                let src = if e.source.is_empty() { String::new() } else { norm(&e.source) };
                fps.push(e.fingerprint.clone());
                if !src.is_empty() {
                    paths.push(src.clone());
                }
                json!({"fingerprint": e.fingerprint, "serial": e.serial, "emails": e.emails, "subject": e.subject,
                    "notBefore": day(e.not_before), "expires": day(e.not_after), "expired": !(e.not_before <= now && now <= e.not_after),
                    "primary": e.primary, "remembered": rem_fps.contains(&e.fingerprint.as_str()) || (!src.is_empty() && rem_paths.contains(&src)),
                    "path": e.source, "name": if e.source.is_empty() { String::new() } else { name_of(&e.source) }})
            })
            .collect();
        let unavailable: Vec<Value> = remembered
            .iter()
            .filter(|i| {
                !((!i.fingerprint.is_empty() && fps.contains(&i.fingerprint)) || paths.contains(&norm(&i.path)))
            })
            .map(|i| json!({"path": i.path, "name": name_of(&i.path), "fingerprint": i.fingerprint}))
            .collect();
        let primary = entries.first();
        json!({"available": true, "unlocked": primary.is_some(), "emails": primary.map(|p| p.emails.clone()).unwrap_or_default(),
            "subject": primary.map(|p| p.subject.clone()).unwrap_or_default(), "expires": primary.map(|p| day(p.not_after)).unwrap_or_default(),
            "remembered": !remembered.is_empty(), "count": certificates.len(), "certificates": certificates, "unavailable": unavailable})
    }
}
