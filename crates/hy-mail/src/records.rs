//! 一个目录里的 DPAPI 保护记录（`<id>.bin`，每个是一份 JSON）：本机草稿和发件记录共用。
//! 文件格式与原系统一致，旧数据直接可读。

use crate::read::lock;
use hy_core::{AppError, AppResult, ErrorCode};
use hy_vault::Protector;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// 解不开（换了 Windows 用户等）和格式不对都报“本机记录不可用”；原文件保留。
fn local(_: hy_vault::VaultError) -> AppError {
    AppError::new(ErrorCode::LocalStorageUnavailable)
}

pub struct Records {
    dir: PathBuf,
    protector: Arc<dyn Protector>,
    lock: Mutex<()>,
}

impl std::fmt::Debug for Records {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Records").field("dir", &self.dir).finish_non_exhaustive()
    }
}

/// 记录 id：1–128 个字母、数字、`_`、`-`（防止路径穿越）。
pub fn id_ok(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Records {
    pub fn new(dir: &Path, protector: Arc<dyn Protector>) -> Self {
        Self { dir: dir.to_path_buf(), protector, lock: Mutex::new(()) }
    }

    /// 读写同一目录时互斥（读-比较-写 要在一把锁里）。
    pub fn guard(&self) -> MutexGuard<'_, ()> {
        lock(&self.lock)
    }

    pub fn path(&self, id: &str) -> AppResult<PathBuf> {
        if !id_ok(id) {
            return Err(ErrorCode::InvalidLocalId.into());
        }
        Ok(self.dir.join(format!("{id}.bin")))
    }

    /// 不存在时 `Ok(None)`；解不开或格式不对时报错，原文件不动。
    pub fn read<T: DeserializeOwned>(&self, id: &str) -> AppResult<Option<T>> {
        hy_vault::read_protected(&*self.protector, &self.path(id)?).map_err(local)
    }

    pub fn write<T: Serialize>(&self, id: &str, value: &T) -> AppResult<()> {
        hy_vault::write_protected(&*self.protector, &self.path(id)?, value).map_err(local)
    }

    pub fn remove(&self, id: &str) -> AppResult<()> {
        match std::fs::remove_file(self.path(id)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(AppError::new(ErrorCode::LocalStorageUnavailable)),
        }
    }

    /// 一份记录现在的大小和修改时间（纳秒）：没变就不用再读。
    pub fn stamp(&self, id: &str) -> Option<(u64, u64)> {
        let meta = std::fs::metadata(self.path(id).ok()?).ok()?;
        let since = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some((meta.len(), u64::try_from(since.as_nanos()).ok()?))
    }

    /// 记录旁边的目录文件（不是 `.bin`，不会当成记录）；读不出就当没有。
    pub fn read_index<T: DeserializeOwned>(&self) -> Option<T> {
        hy_vault::read_protected(&*self.protector, &self.dir.join("index.dat")).ok().flatten()
    }

    pub fn write_index<T: Serialize>(&self, value: &T) {
        let _ = hy_vault::write_protected(&*self.protector, &self.dir.join("index.dat"), value);
    }

    /// 全部 id（按名字排序）和修改时间。目录不存在时为空。
    pub fn list(&self) -> Vec<(String, std::time::SystemTime)> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<(String, std::time::SystemTime)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let id = name.strip_suffix(".bin")?.to_owned();
                let modified = e.metadata().ok()?.modified().ok()?;
                id_ok(&id).then_some((id, modified))
            })
            .collect();
        out.sort();
        out
    }
}
