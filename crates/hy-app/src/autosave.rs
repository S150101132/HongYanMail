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

/// 同名文件内容相同时 exists；不同时换成「名字 (2).eml」…
fn save(account: &Account, mid: &str, folder: &Path) -> Result<&'static str, String> {
    let data = account.mail.raw(mid).map_err(|e| e.code.as_str().to_owned())?;
    let subject = match account.mail.summary(mid) {
        Some(row) if !row.subject.is_empty() => row.subject,
        _ => account
            .mail
            .document(mid)
            .ok()
            .and_then(|d| d.doc.headers.get("subject").map(|v| v.join(", ")))
            .unwrap_or_default(),
    };
    let stem = hy_mail::compose::file_stem(&subject);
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
