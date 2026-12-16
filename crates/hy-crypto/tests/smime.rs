//! 与原系统的兼容性：夹具由原 Python 实现生成（tests/fixtures/make_fixtures.py）。

use chrono::{DateTime, TimeZone, Utc};
use hy_crypto::envelope::{self, AES256_CBC, DES_EDE3_CBC};
use hy_crypto::{Cert, CryptoError, CryptoService, EnvelopeFormat, SignatureStatus, TrustStatus};
use std::path::PathBuf;

const PASSWORD: &str = "hongyan-test"; // 夹具专用测试口令

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn expected() -> serde_json::Value {
    serde_json::from_slice(&fixture("expected.json")).unwrap_or_else(|e| panic!("{e}"))
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 6, 1, 0, 0, 0).single().unwrap_or_default()
}

fn alice_service() -> CryptoService {
    let service = CryptoService::new();
    service.unlock_bytes(&fixture("alice.pfx"), PASSWORD, "alice.pfx", now()).unwrap_or_else(|e| panic!("{e:?}"));
    service
}

#[test]
fn certificate_description_matches_the_original() {
    let cert = Cert::from_der(&fixture("alice.cer")).unwrap_or_else(|e| panic!("{e:?}"));
    let info = cert.describe(TrustStatus::OwnKey, now());
    let exp = expected();
    assert_eq!(info.fingerprint, exp["alice_fingerprint"].as_str().unwrap_or_default());
    assert_eq!(info.subject, exp["alice_subject"].as_str().unwrap_or_default());
    assert_eq!(info.emails, ["alice@example.invalid"]);
    assert!(info.can_encrypt && cert.can_sign());
    let nouse = Cert::from_der(&fixture("nouse.cer")).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(!nouse.can_encrypt(now()) && !nouse.can_sign());
    assert_eq!(Cert::from_der(b"junk").err(), Some(CryptoError::CertFormatUnsupported));
}

#[test]
fn pfx_unlock_modern_and_legacy() {
    for name in ["alice.pfx", "alice-legacy.pfx"] {
        let service = CryptoService::new();
        let info =
            service.unlock_bytes(&fixture(name), PASSWORD, name, now()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(info.trust_status, TrustStatus::OwnKey);
        assert_eq!(service.unlocked_entries(now()).len(), 1);
    }
    let service = CryptoService::new();
    assert_eq!(
        service.unlock_bytes(&fixture("alice.pfx"), "wrong", "", now()).err(),
        Some(CryptoError::CertUnlockFailed)
    );
    assert_eq!(
        service.unlock_bytes(&vec![0; 5 * 1024 * 1024], PASSWORD, "", now()).err(),
        Some(CryptoError::CertFileTooLarge)
    );
    assert_eq!(service.decrypt(&fixture("to-alice.eml"), "", now()).err(), Some(CryptoError::CertLocked));
}

#[test]
fn decrypts_what_the_original_encrypted() {
    let service = alice_service();
    let inner = expected()["inner"].as_str().unwrap_or_default().to_owned();
    let result = service.decrypt(&fixture("to-alice.eml"), "", now()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(result.mime_bytes, inner.as_bytes());
    assert_eq!((result.format, result.signature_status()), ("smime-enveloped-data", "unsigned"));
}

#[test]
fn sign_then_encrypt_like_the_official_client() {
    let service = alice_service();
    let exp = expected();
    let result = service
        .decrypt(&fixture("signed-then-encrypted.eml"), "Alice@example.invalid", now())
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(result.format, exp["signed_then_encrypted"]["format"].as_str().unwrap_or_default());
    assert_eq!(result.signature_status(), "valid");
    assert_eq!(result.mime_bytes, exp["signed_then_encrypted"]["mime"].as_str().unwrap_or_default().as_bytes());
    let report = serde_json::to_value(result.signature.as_ref()).unwrap_or_default();
    for key in ["status", "code", "issuer", "subject", "emails", "emailMatch", "timeValid", "digest"] {
        assert_eq!(report[key], exp["signature"][key], "{key}");
    }
    assert!(report["signedAt"].as_str().is_some_and(|s| s.ends_with("+00:00")));
}

#[test]
fn decrypts_the_original_aes256_envelope() {
    let service = alice_service();
    let der_bytes = fixture("to-alice-aes256.der");
    assert_eq!(envelope::declared_content_algorithm(&der_bytes).as_deref(), Some(AES256_CBC));
    let result = service.decrypt(&smime_entity(&der_bytes), "", now()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(result.mime_bytes, expected()["inner"].as_str().unwrap_or_default().as_bytes());
}

#[test]
fn wrong_key_is_decrypt_failed() {
    let bob = CryptoService::new();
    bob.unlock_bytes(&fixture("bob.pfx"), PASSWORD, "", now()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(bob.decrypt(&fixture("to-alice.eml"), "", now()).err(), Some(CryptoError::DecryptFailed));
    // 两张证书：顺序不影响结果。
    bob.unlock_bytes(&fixture("alice.pfx"), PASSWORD, "", now()).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(bob.decrypt(&fixture("to-alice.eml"), "", now()).is_ok());
}

#[test]
fn verifies_original_signatures_and_detects_tampering() {
    let inner = expected()["inner"].as_str().unwrap_or_default().to_owned();
    let (report, content) = hy_crypto::verify_signed_data(&fixture("signed-opaque.der"), None, "", now());
    assert_eq!((report.status, content.as_slice()), (SignatureStatus::Valid, inner.as_bytes()));
    let (detached, _) =
        hy_crypto::verify_signed_data(&fixture("signed-detached.der"), Some(inner.as_bytes()), "", now());
    assert_eq!(detached.status, SignatureStatus::Valid);
    let (tampered, _) = hy_crypto::verify_signed_data(&fixture("signed-detached.der"), Some(b"changed"), "", now());
    assert_eq!(tampered.status, SignatureStatus::Invalid);
    let (missing, _) = hy_crypto::verify_signed_data(&fixture("signed-detached.der"), None, "", now());
    assert_eq!(missing.code.map(|c| c.as_str()), Some("SIGNED_CONTENT_MISSING"));
}

#[test]
fn our_envelopes_and_signatures_round_trip() {
    let service = alice_service();
    let alice = Cert::from_der(&fixture("alice.cer"))
        .unwrap_or_else(|e| panic!("{e:?}"))
        .describe(TrustStatus::Directory, now());
    let body = b"Content-Type: text/plain\r\n\r\nround trip\r\n";
    let der_bytes = envelope::encrypt_envelope_der(body, &[alice.clone(), alice.clone()], now())
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(envelope::declared_content_algorithm(&der_bytes).as_deref(), Some(AES256_CBC));
    assert_eq!(envelope::recipient_identifiers(&der_bytes).0.len(), 1, "duplicate recipients collapse");
    let mime = smime_entity(&der_bytes);
    let result = service.decrypt(&mime, "", now()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(result.mime_bytes, body);

    let identity = service.signing_identity("alice@example.invalid", now()).unwrap_or_else(|e| panic!("{e:?}"));
    let opaque = hy_crypto::sign_opaque(body, &identity.cert, &identity.key, &identity.chain, now())
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (report, content) = hy_crypto::verify_signed_data(&opaque, None, "alice@example.invalid", now());
    assert_eq!(
        (report.status, report.email_match, content.as_slice()),
        (SignatureStatus::Valid, Some(true), &body[..])
    );
    let detached =
        hy_crypto::sign_detached(body, &identity.cert, &identity.key, &[], now()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(hy_crypto::verify_signed_data(&detached, Some(body), "", now()).0.status, SignatureStatus::Valid);
}

#[test]
fn recipient_checks_never_downgrade() {
    let alice = Cert::from_der(&fixture("alice.cer")).unwrap_or_else(|e| panic!("{e:?}"));
    let untrusted = alice.describe(TrustStatus::Untrusted, now());
    assert_eq!(
        envelope::encrypt_envelope_der(b"x", &[untrusted], now()).err(),
        Some(CryptoError::RecipientCertUntrusted)
    );
    assert_eq!(envelope::encrypt_envelope_der(b"x", &[], now()).err(), Some(CryptoError::RecipientCertMissing));
    let later = Utc.with_ymd_and_hms(2040, 1, 1, 0, 0, 0).single().unwrap_or_default();
    let expired = alice.describe(TrustStatus::Directory, now());
    assert_eq!(envelope::encrypt_envelope_der(b"x", &[expired], later).err(), Some(CryptoError::RecipientCertExpired));
    let nouse = Cert::from_der(&fixture("nouse.cer"))
        .unwrap_or_else(|e| panic!("{e:?}"))
        .describe(TrustStatus::Directory, now());
    assert_eq!(envelope::encrypt_envelope_der(b"x", &[nouse], now()).err(), Some(CryptoError::RecipientCertUsage));
}

#[test]
fn triple_des_content_decrypts() {
    use des::cipher::{BlockModeEncrypt, KeyIvInit};
    let key = [7u8; 24];
    let iv = [9u8; 8];
    let mut data = b"0123456789abc".to_vec();
    let pad = 8 - data.len() % 8;
    data.extend(std::iter::repeat_n(pad as u8, pad));
    let len = data.len();
    cbc::Encryptor::<des::TdesEde3>::new_from_slices(&key, &iv)
        .unwrap_or_else(|e| panic!("{e}"))
        .encrypt_padded::<des::cipher::block_padding::NoPadding>(&mut data, len)
        .unwrap_or_else(|e| panic!("{e}"));
    let plain = envelope::decrypt_content(&data, &key, DES_EDE3_CBC, &iv).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(plain, b"0123456789abc");
    assert_eq!(envelope::decrypt_content(&data, &[8u8; 24], DES_EDE3_CBC, &iv).err(), Some(CryptoError::DecryptFailed));
    assert_eq!(
        envelope::decrypt_content(&data, &key, "1.2.3", &iv).err(),
        Some(CryptoError::EncryptedAlgorithmUnsupported)
    );
}

#[test]
fn envelope_format_detection() {
    assert_eq!(
        hy_crypto::detect_envelope_format(&fixture("to-alice.eml")).ok(),
        Some(Some(EnvelopeFormat::SmimeEnvelopedData))
    );
    let other = b"Content-Type: multipart/encrypted; boundary=x\r\n\r\n";
    assert_eq!(hy_crypto::detect_envelope_format(other).ok(), Some(Some(EnvelopeFormat::UnsupportedCrypto)));
    assert_eq!(hy_crypto::detect_envelope_format(b"Content-Type: text/plain\r\n\r\nx").ok(), Some(None));
}

fn smime_entity(der_bytes: &[u8]) -> Vec<u8> {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(der_bytes);
    let mut out = b"Content-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m\r\nContent-Transfer-Encoding: base64\r\n\r\n".to_vec();
    for chunk in b64.as_bytes().chunks(76) {
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out
}

#[test]
fn hostile_nesting_is_refused_without_crashing() {
    use hy_crypto::der;
    let service = alice_service();
    // 加密内容是一万层构造型 [0]：必须报错，不能递归耗尽栈。
    let mut nested = der::tlv(der::OCTET_STRING, b"x");
    for _ in 0..10_000 {
        nested = der::tlv(der::CONTEXT_0, &nested);
    }
    let alice = Cert::from_der(&fixture("alice.cer")).unwrap_or_else(|e| panic!("{e:?}"));
    let rid = der::seq(&[&alice.issuer_der(), &der::uint(&alice.serial())]);
    let ktri = der::seq(&[
        &der::uint(&[0]),
        &rid,
        &der::algorithm("1.2.840.113549.1.1.1", Some(&der::null())),
        &der::octets(&[1; 256]),
    ]);
    let eci =
        der::seq(&[&der::oid(envelope::DATA), &der::algorithm(AES256_CBC, Some(&der::octets(&[0; 16]))), &nested]);
    let env = der::seq(&[&der::uint(&[0]), &der::set_of(vec![ktri]), &eci]);
    let hostile = der::seq(&[&der::oid(envelope::ENVELOPED_DATA), &der::tlv(der::CONTEXT_0, &env)]);
    assert!(service.decrypt(&smime_entity(&hostile), "", now()).is_err());
    // 深层嵌套的 MIME（签名剥离时解析）同样不能崩。
    let mut mime = b"Content-Type: text/plain\r\n\r\nx".to_vec();
    for i in 0..2_000 {
        let mut outer = format!("Content-Type: multipart/mixed; boundary=\"b{i}x\"\r\n\r\n--b{i}x\r\n").into_bytes();
        outer.extend_from_slice(&mime);
        outer.extend_from_slice(format!("\r\n--b{i}x--\r\n").as_bytes());
        mime = outer;
    }
    assert!(hy_crypto::unwrap_signed(&mime, "", now()).is_ok_and(|r| r.is_none()));
}
