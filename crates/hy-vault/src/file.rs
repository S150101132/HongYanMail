//! DPAPI 保护的单个 JSON 文件（account.bin、certificate.bin、ai.bin、mcp.key、草稿、发件箱记录）。

use crate::{Protector, VaultError, VaultResult};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::Path;

/// 读：文件不存在时 `Ok(None)`；解不开时 `Locked`（原文件保留不动）。
pub fn read_protected<T: DeserializeOwned>(protector: &dyn Protector, path: &Path) -> VaultResult<Option<T>> {
    let sealed = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(VaultError::Io),
    };
    let plain = protector.unprotect(&sealed)?;
    serde_json::from_slice(&plain).map(Some).map_err(|_| VaultError::Invalid)
}

/// 写：先写同目录临时文件并落盘，再原子替换。读者要么看到旧文件，要么看到完整的新文件。
pub fn write_protected<T: Serialize + ?Sized>(protector: &dyn Protector, path: &Path, value: &T) -> VaultResult<()> {
    let plain = serde_json::to_vec(value).map_err(|_| VaultError::Invalid)?;
    write_bytes_atomic(path, &protector.protect(&plain)?)
}

/// 原子写入：同目录临时文件 → 落盘 → 改名替换。
pub(crate) fn write_bytes_atomic(path: &Path, sealed: &[u8]) -> VaultResult<()> {
    let dir = path.parent().ok_or(VaultError::Io)?;
    std::fs::create_dir_all(dir).map_err(|_| VaultError::Io)?;
    let mut name = path.file_name().ok_or(VaultError::Io)?.to_os_string();
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| VaultError::Io)?;
    name.push(format!(".{}.tmp", u64::from_le_bytes(nonce)));
    let temporary = dir.join(name);
    let result = (|| {
        let mut f = std::fs::File::create(&temporary)?;
        f.write_all(sealed)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|_| VaultError::Io)
}
