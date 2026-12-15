//! 当前 Windows 用户的 DPAPI。没有明文回退。

use crate::VaultResult;

/// 保护/解除保护一段字节（测试里换成假的）。
pub trait Protector: Send + Sync {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>>;
    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>>;
}

/// 真实的 DPAPI（`CryptProtectData`/`CryptUnprotectData`，当前用户，禁止弹界面）。
#[derive(Clone, Copy, Debug, Default)]
pub struct Dpapi;

#[cfg(windows)]
#[allow(unsafe_code)] // 全仓库唯一的 unsafe：调用 Win32 DPAPI。
mod win {
    use crate::{VaultError, VaultResult};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    pub fn transform(data: &[u8], decrypt: bool) -> VaultResult<Vec<u8>> {
        let len = u32::try_from(data.len()).map_err(|_| VaultError::Io)?;
        let input = CRYPT_INTEGER_BLOB { cbData: len, pbData: data.as_ptr().cast_mut() };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: input 指向 data（调用期间有效、只读）；其余可选参数为空；output 由系统分配，
        // 下面复制后用 LocalFree 释放，且只释放一次。
        let ok = unsafe {
            if decrypt {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 {
            return Err(if decrypt { VaultError::Locked } else { VaultError::ProtectFailed });
        }
        if output.pbData.is_null() {
            return Ok(Vec::new()); // 空明文。
        }
        let len = output.cbData as usize;
        // SAFETY: 调用成功时 output 指向系统分配的 cbData 字节。
        let bytes = unsafe { std::slice::from_raw_parts(output.pbData, len) }.to_vec();
        if decrypt {
            // 释放前抹掉明文副本。SAFETY: 同一块 cbData 字节，此后不再读取。
            for i in 0..len {
                unsafe { std::ptr::write_volatile(output.pbData.add(i), 0) };
            }
        }
        // SAFETY: pbData 由 DPAPI 用 LocalAlloc 分配，只释放一次。
        unsafe { LocalFree(output.pbData.cast()) };
        Ok(bytes)
    }
}

impl Protector for Dpapi {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        #[cfg(windows)]
        return win::transform(plain, false);
        #[cfg(not(windows))]
        {
            let _ = plain;
            Err(crate::VaultError::Unavailable)
        }
    }

    fn unprotect(&self, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        #[cfg(windows)]
        return win::transform(sealed, true);
        #[cfg(not(windows))]
        {
            let _ = sealed;
            Err(crate::VaultError::Unavailable)
        }
    }
}
