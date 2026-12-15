//! 一把 AES-256-GCM 密钥下的记录封装。

use crate::{VaultError, VaultResult};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::Serialize;
use serde::de::DeserializeOwned;

const NONCE: usize = 12;

/// 记录 = `nonce || 密文 || tag`，AAD 是记录名。记录名把密文绑在它的位置上：
/// 把一条记录的密文挪到另一个键下会解不开。
pub struct Sealer {
    aead: Aes256Gcm,
    key: [u8; 32],
}

impl std::fmt::Debug for Sealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sealer(..)")
    }
}

impl Sealer {
    pub fn new(key: &[u8]) -> VaultResult<Self> {
        let key: [u8; 32] = key.try_into().map_err(|_| VaultError::Locked)?;
        let aead = Aes256Gcm::new_from_slice(&key).map_err(|_| VaultError::Locked)?;
        Ok(Self { aead, key })
    }

    pub fn generate_key() -> VaultResult<[u8; 32]> {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|_| VaultError::Io)?;
        Ok(key)
    }

    /// 由密钥派生的稳定字节（例如原系统记忆库的项目键 `sha256(b"hongyan-memory-project" + key)` 由上层计算）。
    pub fn key_bytes(&self) -> &[u8; 32] {
        &self.key
    }

    pub fn seal(&self, aad: &str, plain: &[u8]) -> VaultResult<Vec<u8>> {
        let mut nonce = [0u8; NONCE];
        getrandom::fill(&mut nonce).map_err(|_| VaultError::Io)?;
        let sealed = self
            .aead
            .encrypt(&Nonce::from(nonce), Payload { msg: plain, aad: aad.as_bytes() })
            .map_err(|_| VaultError::Io)?;
        Ok([&nonce[..], &sealed].concat())
    }

    pub fn open(&self, aad: &str, blob: &[u8]) -> VaultResult<Vec<u8>> {
        if blob.len() < NONCE + 16 {
            return Err(VaultError::Locked);
        }
        let (nonce, sealed) = blob.split_at(NONCE);
        let nonce: [u8; NONCE] = nonce.try_into().map_err(|_| VaultError::Locked)?;
        self.aead
            .decrypt(&Nonce::from(nonce), Payload { msg: sealed, aad: aad.as_bytes() })
            .map_err(|_| VaultError::Locked)
    }

    /// JSON 记录（与原系统 `json.dumps(..., ensure_ascii=False)` 互读）。
    pub fn seal_json<T: Serialize + ?Sized>(&self, aad: &str, value: &T) -> VaultResult<Vec<u8>> {
        self.seal(aad, &serde_json::to_vec(value).map_err(|_| VaultError::Invalid)?)
    }

    pub fn open_json<T: DeserializeOwned>(&self, aad: &str, blob: &[u8]) -> VaultResult<T> {
        serde_json::from_slice(&self.open(aad, blob)?).map_err(|_| VaultError::Invalid)
    }
}
