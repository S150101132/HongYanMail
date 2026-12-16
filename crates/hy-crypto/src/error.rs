//! 错误就是统一词表里的错误码（S/MIME 相关的那些）；不另立一套。
pub use hy_core::error::ErrorCode as CryptoError;

pub type CryptoResult<T> = Result<T, CryptoError>;
