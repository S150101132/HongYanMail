//! 加密邮件与 AI（K3）：这封邮件的正文现在能否交给 AI 服务。
//!
//! 后端、问鸿雁的 `read_mail` 工具、转为任务和理解层都只用这一条规则。公司不设限制
//! （用户，2026-10-21）：用户逐封同意，或在「设置 → AI 助手」中一次同意全部。

use serde::{Deserialize, Serialize};

/// 邮件的加密状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EncryptionState {
    /// 明文邮件。
    #[default]
    None,
    /// 已用本机证书解开的加密邮件。
    Decrypted,
    /// 证书未解锁，读不到正文。
    Locked,
}

/// 判断结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Ok,
    /// 证书未解锁，没有可读内容。
    Locked,
    /// 加密邮件：先由用户决定。
    Ask,
}

/// `allowed`：用户现在为这封邮件同意了；`auto_ok`：已一次同意全部且未被排除（只对已解密邮件询问）。
pub fn access(state: EncryptionState, allowed: bool, auto_ok: impl FnOnce() -> bool) -> Access {
    match state {
        EncryptionState::Locked => Access::Locked,
        EncryptionState::Decrypted if !allowed && !auto_ok() => Access::Ask,
        _ => Access::Ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_cases() {
        assert_eq!(
            access(EncryptionState::Locked, true, || true),
            Access::Locked
        );
        assert_eq!(access(EncryptionState::None, false, || false), Access::Ok);
        assert_eq!(
            access(EncryptionState::Decrypted, false, || false),
            Access::Ask
        );
        assert_eq!(
            access(EncryptionState::Decrypted, true, || false),
            Access::Ok
        );
        assert_eq!(
            access(EncryptionState::Decrypted, false, || true),
            Access::Ok
        );
    }

    #[test]
    fn auto_ok_is_only_asked_for_decrypted_mail() {
        let mut asked = false;
        let _ = access(EncryptionState::None, false, || {
            asked = true;
            true
        });
        assert!(!asked);
    }
}
