//! 第一次启动时，把原来 Python 版的资料复制一份过来。原来的文件只读，一个字节也不改；
//! 之后两版各用各的，互不影响。

use crate::stored;
use hy_core::error::AppResult;
use hy_mail::cache::MailCache;
use hy_vault::Protector;
use std::path::{Path, PathBuf};

/// 复制的东西：登录和证书、AI 设置、草稿、缓存（设置、签名、工作记忆、存档目录都在里面）、任务、使用统计，
/// 以及 outbox（发送记录：只用来提醒“这封可能已经发出”，不会自动重发）。不带 mcp.key（AI 工具的连接密钥）、日志和临时文件。
const COPIED: [&str; 8] =
    ["account.bin", "certificate.bin", "ai.bin", "usage.json", "drafts", "outbox", "cache", "tasks"];

/// 原来版本的数据目录；没有登录过就是 None。
pub fn old_data() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("CoremailDesktopPreview");
    dir.join("cache").is_dir().then_some(dir)
}

/// 新版还没有自己的资料（没登录过）。
pub fn is_fresh(data: &Path) -> bool {
    !COPIED.iter().any(|name| data.join(name).exists())
}

/// 复制一份。先在旁边整理好再换过去：中途失败不留下半份。调用时原来的版本必须已经退出（数据库没人在写）。
pub fn import(old: &Path, data: &Path, protector: &dyn Protector) -> AppResult<()> {
    let staging = data.join("importing");
    let result = prepare(old, &staging, protector).and_then(|()| {
        let names: Vec<_> = COPIED.iter().filter(|n| staging.join(n).exists()).collect();
        for (i, name) in names.iter().enumerate() {
            if std::fs::rename(staging.join(name), data.join(name)).is_err() {
                // 退回去：只动刚挪过去的这几样。
                names[..i].iter().for_each(|n| drop(std::fs::rename(data.join(n), staging.join(n))));
                return Err(stored());
            }
        }
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn prepare(old: &Path, staging: &Path, protector: &dyn Protector) -> AppResult<()> {
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging).map_err(|_| stored())?;
    for name in COPIED {
        copy(&old.join(name), &staging.join(name)).map_err(|_| stored())?;
    }
    // 等着发出的信留给原来的版本发，否则两版会各发一次；草稿本身已经复制过来。
    for entry in std::fs::read_dir(staging.join("cache")).map_err(|_| stored())?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(account) = name.strip_suffix(".db").filter(|a| !a.contains('.')) else { continue };
        let cache =
            MailCache::open(&staging.join("cache").join(format!("{account}.db")), protector).map_err(|_| stored())?;
        for key in ["outbox", "unsentHeld"] {
            cache.set(key, &serde_json::json!([])).map_err(|_| stored())?;
        }
    }
    // 任务文件夹（Excel）仍由原来的版本写，新版先只写自己的练习文件夹。
    if staging.join("tasks").join("tasks.db").exists() {
        hy_tasks::center::TaskCenter::open(&staging.join("tasks"), protector, None)?.stop_live()?;
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if from.exists() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}
