//! 记录编号和时间戳的唯一实现。

use std::time::{SystemTime, UNIX_EPOCH};

/// 现在的 Unix 时间（秒，带小数；与原系统 `time.time()` 相同）。
pub fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `bytes` 个随机字节的小写十六进制（原系统 `uuid4().hex[:2*bytes]`）。只用于记录编号：fastrand 不是密码学随机，
/// 不能用于密钥、nonce 或令牌。
pub fn random_hex(bytes: usize) -> String {
    (0..bytes).map(|_| format!("{:02x}", fastrand::u8(..))).collect()
}
