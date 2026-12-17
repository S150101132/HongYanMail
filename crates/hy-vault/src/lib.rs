//! 本机加密存储的唯一实现（替代原系统 `app/cache.py`、`tasks/store.py`、`memory/store.py`、
//! `archive/catalog.py` 各自复制的四套骨架，以及 `storage/dpapi.py` 和三处 DPAPI 文件读写）。
//!
//! 数据格式与原系统逐字节兼容，原数据文件可直接打开：
//! - 密钥：32 字节 AES-256 密钥，经当前 Windows 用户 DPAPI 保护（`CRYPTPROTECT_UI_FORBIDDEN`，无附加熵），
//!   存在库文件旁的 `.key`（`acct.db` → `acct.key`，`acct.memory.db` → `acct.memory.key`）。
//! - 记录：`nonce(12) || AES-GCM 密文 || tag(16)`，AAD 是记录名的 UTF-8（如 `kv:<键>`、`task:<id>`）。
//! - DPAPI 文件（account.bin 等）：DPAPI 密文包着 UTF-8 JSON；原子替换写入。

mod dpapi;
mod file;
mod sealed;
mod store;

pub use dpapi::{Dpapi, Protector};
pub use file::{read_protected, write_protected};
pub use sealed::Sealer;
pub use store::{Durability, Store, key_path};

/// 存储层的失败。上层按自己的场景换成固定错误码（如任务库 `TASK_STORE_LOCKED`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultError {
    /// 有数据却没有密钥，或密钥/记录解不开（不是创建它的 Windows 用户，或文件被换过）。
    /// 绝不在这种情况下新建空库覆盖原数据。
    Locked,
    /// 这台机器上没有 DPAPI（非 Windows）。
    Unavailable,
    /// DPAPI 加密失败：没有写出任何明文。
    ProtectFailed,
    /// 读写文件或数据库失败。
    Io,
    /// 记录内容不是期望的 JSON。
    Invalid,
}

impl VaultError {
    /// 默认的固定错误码；上层可以用自己的场景码代替 `Locked`。
    pub const fn code(self, locked: hy_core::ErrorCode) -> hy_core::ErrorCode {
        use hy_core::ErrorCode as E;
        match self {
            Self::Locked => locked,
            Self::Unavailable => E::DpapiUnavailable,
            Self::ProtectFailed => E::ProtectionFailed,
            Self::Io | Self::Invalid => E::UnprotectFailed,
        }
    }
}

pub type VaultResult<T> = Result<T, VaultError>;
