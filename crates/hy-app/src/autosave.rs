//! 打开时自动存档：文件夹右键选了本地文件夹的，打开这个文件夹里的邮件时把原文（加密的仍是加密的）存成 .eml。

use crate::{Account, App};
use std::io::Write;
use std::path::Path;

impl App {
    /// 自动存档这封邮件（只对自己邮箱里、不是本地导入的邮件）→ saved / exists / failed；这个文件夹没设置时 None。
    pub(crate) fn auto_save(&self, account: &Account, mid: &str, fid: &str) -> Option<&'static str> {
        let prefs = self.prefs();
        let folder = prefs.get("autoSave")?.get(fid)?.as_str().filter(|f| !f.is_empty())?.to_owned();
        if hy_mail::Mail::local_only(mid) {
            return None;
        }
        Some(match save(account, mid, Path::new(&folder)) {
            Ok(done) => done,
            Err(code) => {
                let line = format!("{} {code}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.data_dir.join("autosave-errors.log"))
                {
                    let _ = f.write_all(line.as_bytes());
                }
                "failed"
            }
        })
    }
}

impl App {
    /// 存这封邮件用的文件名（不含扩展名）。
    pub fn file_stem(&self, mid: &str) -> hy_core::error::AppResult<String> {
        Ok(stem(&*self.account()?, mid))
    }

    /// （文件名，原文）：服务器上存的原样，加密的仍是加密的。存档、复制邮件用。
    pub fn export_eml(&self, mid: &str) -> hy_core::error::AppResult<(String, Vec<u8>)> {
        let account = self.account()?;
        let data = account.mail.raw(mid)?;
        Ok((format!("{}.eml", stem(&account, mid)), data))
    }
}

/// 存邮件时的文件名：主题去掉路径字符。
fn stem(account: &Account, mid: &str) -> String {
    let subject = match account.mail.summary(mid) {
        Some(row) if !row.subject.is_empty() => row.subject,
        _ => account
            .mail
            .document(mid)
            .ok()
            .and_then(|d| d.doc.headers.get("subject").map(|v| v.join(", ")))
            .unwrap_or_default(),
    };
    hy_mail::compose::file_stem(&subject)
}

/// 同名文件内容相同时 exists；不同时换成「名字 (2).eml」…
fn save(account: &Account, mid: &str, folder: &Path) -> Result<&'static str, String> {
    let data = account.mail.raw(mid).map_err(|e| e.code.as_str().to_owned())?;
    let stem = stem(account, mid);
    let (mut target, mut n) = (folder.join(format!("{stem}.eml")), 1);
    while target.exists() {
        let same = std::fs::metadata(&target).is_ok_and(|m| m.len() == data.len() as u64)
            && std::fs::read(&target).is_ok_and(|b| b == data);
        if same {
            return Ok("exists");
        }
        n += 1;
        target = folder.join(format!("{stem} ({n}).eml"));
    }
    let io = |e: std::io::Error| format!("{:?}", e.kind());
    std::fs::create_dir_all(folder).map_err(io)?;
    std::fs::write(&target, &data).map_err(io)?;
    Ok("saved")
}
