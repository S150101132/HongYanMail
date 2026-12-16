//! S/MIME：证书规则、CMS 信封解密与生成、签名与验签、PFX 解锁（原 `crypto/` 包）。
//!
//! 密码原语全部来自 RustCrypto（纯 Rust，见 ADR-0005）；CMS 结构的读取是手写的宽容解析，
//! 因为供应商实现有不合标准的变体。

pub mod cert;
pub mod der;
pub mod envelope;
pub mod error;
pub mod service;
pub mod signature;

pub use cert::{Cert, CertificateInfo, TrustStatus, validate_recipient};
pub use error::{CryptoError, CryptoResult};
pub use service::{
    CryptoService, DecryptionResult, EnvelopeFormat, SigningIdentity, UnlockedEntry, detect_envelope_format,
};
pub use signature::{
    SignatureCode, SignatureReport, SignatureStatus, sign_detached, sign_opaque, unwrap_signed, verify_signed_data,
};
