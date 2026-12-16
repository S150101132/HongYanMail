//! CMS EnvelopedData：解析、解密（3DES/AES-CBC，RSA 密钥传输）、生成（AES-256-CBC）。
//!
//! 本部署实际用 3DES-CBC 加密，供应商实现还有非标准的结构变体（见 `der`），所以解析是宽容的；
//! 生成则只产出标准结构。

use crate::cert::{CertificateInfo, RSA_ENCRYPTION, validate_recipient};
use crate::der::{self, Tlv};
use crate::error::{CryptoError, CryptoResult};
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use chrono::{DateTime, Utc};
use rsa::PrivateKey;

pub const DATA: &str = "1.2.840.113549.1.7.1";
pub const SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
pub const ENVELOPED_DATA: &str = "1.2.840.113549.1.7.3";
pub const DES_EDE3_CBC: &str = "1.2.840.113549.3.7";
pub const AES128_CBC: &str = "2.16.840.1.101.3.4.1.2";
pub const AES192_CBC: &str = "2.16.840.1.101.3.4.1.22";
pub const AES256_CBC: &str = "2.16.840.1.101.3.4.1.42";
/// 内容加密算法 → (显示名, 密钥长度, 分组长度)。
pub const SUPPORTED_CONTENT_ALGORITHMS: [(&str, &str, usize, usize); 4] = [
    (DES_EDE3_CBC, "des-ede3-cbc", 24, 8),
    (AES128_CBC, "aes128-cbc", 16, 16),
    (AES192_CBC, "aes192-cbc", 24, 16),
    (AES256_CBC, "aes256-cbc", 32, 16),
];
pub const MAX_CIPHERTEXT: usize = 64 * 1024 * 1024;
pub const MAX_ENVELOPE: usize = 25 * 1024 * 1024;

fn algorithm_spec(oid: &str) -> Option<(&'static str, usize, usize)> {
    SUPPORTED_CONTENT_ALGORITHMS.iter().find(|(o, ..)| *o == oid).map(|(_, n, k, b)| (*n, *k, *b))
}

/// 解析出的 EncryptedContentInfo 和收件人条目。
#[derive(Debug)]
pub struct Enveloped<'a> {
    pub recipients: Vec<&'a [u8]>,
    pub algorithm: String,
    pub iv: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

fn invalid<T>(_: T) -> CryptoError {
    CryptoError::InvalidEncryptedMessage
}

/// ContentInfo 的内容类型（OID）与 [0] 内容。
fn content_info(der_bytes: &[u8]) -> Option<(String, Vec<Tlv<'_>>)> {
    let (top, _) = der::element(der_bytes, 0).ok()?;
    if top.tag != der::SEQUENCE {
        return None;
    }
    let fields = der::children(top.body).ok()?;
    let first = fields.first().filter(|f| f.tag == der::OID)?;
    Some((der::decode_oid(first.body).ok()?, fields))
}

pub fn looks_like_enveloped_data(der_bytes: &[u8]) -> bool {
    content_info(der_bytes).is_some_and(|(t, _)| t == ENVELOPED_DATA)
}

pub fn looks_like_signed_data(der_bytes: &[u8]) -> bool {
    content_info(der_bytes).is_some_and(|(t, _)| t == SIGNED_DATA)
}

fn parse_encrypted_content_info(body: &[u8]) -> CryptoResult<(String, Vec<u8>, Vec<u8>)> {
    let fields = der::children(body).map_err(invalid)?;
    let mut index = usize::from(fields.first().is_some_and(|f| f.tag == der::OID));
    let algorithm_field =
        fields.get(index).filter(|f| f.tag == der::SEQUENCE).ok_or(CryptoError::InvalidEncryptedMessage)?;
    let algorithm_fields = der::children(algorithm_field.body).map_err(invalid)?;
    let oid = algorithm_fields.first().filter(|f| f.tag == der::OID).ok_or(CryptoError::InvalidEncryptedMessage)?;
    let algorithm = der::decode_oid(oid.body).map_err(invalid)?;
    let iv = algorithm_fields.get(1).map(|f| f.body.to_vec()).unwrap_or_default();
    index += 1;
    let mut ciphertext = Vec::new();
    for field in &fields[index.min(fields.len())..] {
        match field.tag {
            der::OCTET_STRING | der::CONTEXT_PRIMITIVE_0 | der::CONTEXT_PRIMITIVE_2 => {
                ciphertext.extend_from_slice(field.body)
            }
            der::CONTEXT_0 | der::CONTEXT_2 => ciphertext.extend(der::collect_octets(field.body).map_err(invalid)?),
            _ => {}
        }
    }
    if ciphertext.is_empty() {
        return Err(CryptoError::InvalidEncryptedMessage);
    }
    Ok((algorithm, iv, ciphertext))
}

fn recipient_entries<'a>(field: &Tlv<'a>) -> CryptoResult<Vec<&'a [u8]>> {
    let bodies = |b: &'a [u8]| der::children(b).map(|c| c.into_iter().map(|t| t.body).collect::<Vec<_>>());
    match field.tag {
        der::SET => bodies(field.body).map_err(invalid),
        der::CONTEXT_0 | der::CONTEXT_2 => match der::element(field.body, 0) {
            Err(_) => Ok(vec![field.body]),
            Ok((inner, _)) if inner.tag == der::SET => bodies(inner.body).map_err(invalid),
            Ok(_) => bodies(field.body).map_err(invalid),
        },
        _ => Err(CryptoError::InvalidEncryptedMessage),
    }
}

/// 解析 envelopedData 类型的 ContentInfo。
pub fn parse_enveloped_data(der_bytes: &[u8]) -> CryptoResult<Enveloped<'_>> {
    let (content_type, fields) = content_info(der_bytes).ok_or(CryptoError::InvalidEncryptedMessage)?;
    if content_type != ENVELOPED_DATA {
        return Err(CryptoError::UnsupportedEncryptionFormat);
    }
    let content = fields.get(1).filter(|f| f.tag == der::CONTEXT_0).ok_or(CryptoError::InvalidEncryptedMessage)?;
    let inner = der::children(der::unwrap_explicit(content.body)).map_err(invalid)?;
    if inner.len() < 3 {
        return Err(CryptoError::InvalidEncryptedMessage);
    }
    // 标准里可选的 originatorInfo [0]（在 recipientInfos 前）和 unprotectedAttrs [1]（在最后）。
    let recipients_index = if inner[1].tag == der::CONTEXT_0 && inner[2].tag == der::SET { 2 } else { 1 };
    let content_index = if inner[inner.len() - 1].tag == der::CONTEXT_1 { inner.len() - 2 } else { inner.len() - 1 };
    if content_index <= recipients_index {
        return Err(CryptoError::InvalidEncryptedMessage);
    }
    let recipients = recipient_entries(&inner[recipients_index])?;
    let (algorithm, iv, ciphertext) = parse_encrypted_content_info(inner[content_index].body)?;
    Ok(Enveloped { recipients, algorithm, iv, ciphertext })
}

/// 信封声明的内容加密算法：区分“算法不支持”和“私钥不匹配”。
pub fn declared_content_algorithm(der_bytes: &[u8]) -> Option<String> {
    parse_enveloped_data(der_bytes).ok().map(|e| e.algorithm)
}

/// signedData 的封装内容（分离签名时为空）。
pub fn signed_data_encapsulated(der_bytes: &[u8]) -> Vec<u8> {
    (|| -> Option<Vec<u8>> {
        let (_, fields) = content_info(der_bytes)?;
        let content = fields.get(1).filter(|f| f.tag == der::CONTEXT_0)?;
        let signed = der::children(der::unwrap_explicit(content.body)).ok()?;
        let encap = signed.get(2).filter(|f| f.tag == der::SEQUENCE)?;
        for field in der::children(encap.body).ok()?.into_iter().skip(1) {
            match field.tag {
                der::OCTET_STRING | der::CONTEXT_PRIMITIVE_0 => return Some(field.body.to_vec()),
                // eContent 可能再包一层显式标签。
                der::CONTEXT_0 => {
                    let inner = der::children(field.body).ok()?;
                    return inner
                        .iter()
                        .find(|t| matches!(t.tag, der::OCTET_STRING | der::CONTEXT_PRIMITIVE_0))
                        .map(|t| t.body.to_vec())
                        .or_else(|| der::collect_octets(field.body).ok());
                }
                _ => {}
            }
        }
        None
    })()
    .unwrap_or_default()
}

/// 信封声明的收件人：(序列号集合, 主题密钥标识集合)。用于先试最可能的证书。
pub fn recipient_identifiers(der_bytes: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let inner;
    let der_bytes = if looks_like_signed_data(der_bytes) {
        inner = signed_data_encapsulated(der_bytes);
        inner.as_slice()
    } else {
        der_bytes
    };
    let (mut serials, mut skis) = (Vec::new(), Vec::new());
    if let Ok(env) = parse_enveloped_data(der_bytes) {
        for entry in env.recipients {
            for field in der::children(entry).unwrap_or_default() {
                if field.tag == der::CONTEXT_PRIMITIVE_0 {
                    skis.push(field.body.to_vec());
                } else if field.tag == der::SEQUENCE {
                    let sub = der::children(field.body).unwrap_or_default();
                    if let [issuer, serial] = sub.as_slice()
                        && issuer.tag == der::SEQUENCE
                        && serial.tag == der::INTEGER
                    {
                        serials.push(der::magnitude(serial.body).to_vec());
                    }
                }
            }
        }
    }
    (serials, skis)
}

/// KeyTransRecipientInfo 里的 (算法 OID, 包装的密钥)。按类型挑字段：收件人标识本身也是 SEQUENCE。
fn key_transport_fields(entry: &[u8]) -> (Option<String>, Option<&[u8]>) {
    let Ok(fields) = der::children(entry) else { return (None, None) };
    let (mut algorithm, mut wrapped) = (None, None);
    for field in fields {
        if field.tag == der::SEQUENCE && algorithm.is_none() {
            let candidate = der::children(field.body).unwrap_or_default();
            if let Some(first) = candidate.first().filter(|f| f.tag == der::OID) {
                algorithm = der::decode_oid(first.body).ok();
            }
        } else if field.tag == der::OCTET_STRING && wrapped.is_none() {
            wrapped = Some(field.body);
        }
    }
    (algorithm, wrapped)
}

/// 候选内容密钥，长度合适的在前。PKCS#1 v1.5 解包不能证明条目属于这把私钥（错钥偶尔也能解出东西），
/// 真正确认靠调用方的填充校验。
fn unwrap_content_keys(recipients: &[&[u8]], key: &PrivateKey, key_size: usize) -> CryptoResult<Vec<Vec<u8>>> {
    let (mut matching, mut other, mut unsupported) = (Vec::new(), Vec::new(), false);
    for entry in recipients {
        let (algorithm, wrapped) = key_transport_fields(entry);
        let (Some(algorithm), Some(wrapped)) = (algorithm, wrapped.filter(|w| !w.is_empty())) else { continue };
        if algorithm != RSA_ENCRYPTION {
            unsupported = true;
            continue;
        }
        let Ok(candidate) = key.pkcs1v15_decrypt(wrapped) else { continue };
        if candidate.len() == key_size { matching.push(candidate) } else { other.push(candidate) }
    }
    if matching.is_empty() && other.is_empty() {
        return Err(if unsupported { CryptoError::EncryptedAlgorithmUnsupported } else { CryptoError::DecryptFailed });
    }
    matching.extend(other);
    Ok(matching)
}

/// 去掉 PKCS#7 填充。
fn strip_padding(mut padded: Vec<u8>, block: usize) -> CryptoResult<Vec<u8>> {
    if padded.is_empty() || !padded.len().is_multiple_of(block) {
        return Err(CryptoError::InvalidEncryptedMessage);
    }
    let count = usize::from(padded[padded.len() - 1]);
    if !(1..=block).contains(&count) || padded[padded.len() - count..].iter().any(|b| usize::from(*b) != count) {
        return Err(CryptoError::DecryptFailed);
    }
    padded.truncate(padded.len() - count);
    Ok(padded)
}

fn cbc_decrypt<C>(key: &[u8], iv: &[u8], data: &mut [u8]) -> CryptoResult<()>
where
    cbc::Decryptor<C>: KeyIvInit + BlockModeDecrypt,
    C: aes::cipher::BlockCipherDecrypt,
{
    let decryptor = cbc::Decryptor::<C>::new_from_slices(key, iv).map_err(|_| CryptoError::InvalidEncryptedMessage)?;
    decryptor.decrypt_padded::<aes::cipher::block_padding::NoPadding>(data).map_err(|_| CryptoError::DecryptFailed)?;
    Ok(())
}

pub fn decrypt_content(ciphertext: &[u8], key: &[u8], algorithm: &str, iv: &[u8]) -> CryptoResult<Vec<u8>> {
    if ciphertext.len() > MAX_CIPHERTEXT {
        return Err(CryptoError::MessageTooLarge);
    }
    let (_, key_size, block) = algorithm_spec(algorithm).ok_or(CryptoError::EncryptedAlgorithmUnsupported)?;
    if key.len() < key_size || ciphertext.is_empty() || !ciphertext.len().is_multiple_of(block) || iv.len() != block {
        return Err(CryptoError::InvalidEncryptedMessage);
    }
    let key = &key[..key_size];
    let mut data = ciphertext.to_vec();
    match algorithm {
        DES_EDE3_CBC => cbc_decrypt::<des::TdesEde3>(key, iv, &mut data)?,
        AES128_CBC => cbc_decrypt::<aes::Aes128>(key, iv, &mut data)?,
        AES192_CBC => cbc_decrypt::<aes::Aes192>(key, iv, &mut data)?,
        _ => cbc_decrypt::<aes::Aes256>(key, iv, &mut data)?,
    }
    strip_padding(data, block)
}

/// 解开信封（外面若有一层 signedData 先剥掉）。返回 (明文, 算法显示名)。
pub fn decrypt_message(der_bytes: &[u8], key: &PrivateKey) -> CryptoResult<(Vec<u8>, &'static str)> {
    let inner;
    let der_bytes = if looks_like_signed_data(der_bytes) {
        inner = signed_data_encapsulated(der_bytes);
        if inner.is_empty() {
            return Err(CryptoError::InvalidEncryptedMessage);
        }
        inner.as_slice()
    } else {
        der_bytes
    };
    let env = parse_enveloped_data(der_bytes)?;
    let (name, key_size, _) = algorithm_spec(&env.algorithm).ok_or(CryptoError::EncryptedAlgorithmUnsupported)?;
    let mut last = CryptoError::DecryptFailed;
    for candidate in unwrap_content_keys(&env.recipients, key, key_size)? {
        if candidate.len() < key_size {
            last = CryptoError::DecryptFailed;
            continue;
        }
        match decrypt_content(&env.ciphertext, &candidate, &env.algorithm, &env.iv) {
            Ok(plain) => return Ok((plain, name)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// 生成 CMS EnvelopedData（AES-256-CBC，RSA 密钥传输）的 DER，作为顶层 application/pkcs7-mime 的内容。
/// 收件人按指纹去重；每张证书都先过 `validate_recipient`。
pub fn encrypt_envelope_der(data: &[u8], recipients: &[CertificateInfo], now: DateTime<Utc>) -> CryptoResult<Vec<u8>> {
    if data.len() > MAX_ENVELOPE {
        return Err(CryptoError::MessageTooLarge);
    }
    if recipients.is_empty() {
        return Err(CryptoError::RecipientCertMissing);
    }
    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    getrandom::fill(&mut key).map_err(|_| CryptoError::EncryptFailed)?;
    getrandom::fill(&mut iv).map_err(|_| CryptoError::EncryptFailed)?;
    let mut seen = Vec::new();
    let mut infos = Vec::new();
    for info in recipients {
        let cert = validate_recipient(info, now)?;
        // 按证书本身去重，不信调用方给的指纹。
        let fingerprint = cert.fingerprint();
        if seen.contains(&fingerprint) {
            continue;
        }
        seen.push(fingerprint);
        let public = cert.rsa_public_key().ok_or(CryptoError::EncryptFailed)?;
        let wrapped = public.pkcs1v15_encrypt(&key).map_err(|_| CryptoError::EncryptFailed)?;
        let rid = der::seq(&[&cert.issuer_der(), &der::uint(&cert.serial())]);
        infos.push(der::seq(&[
            &der::uint(&[0]),
            &rid,
            &der::algorithm(RSA_ENCRYPTION, Some(&der::null())),
            &der::octets(&wrapped),
        ]));
    }
    let mut buffer = data.to_vec();
    let pad = 16 - buffer.len() % 16;
    buffer.extend(std::iter::repeat_n(pad as u8, pad));
    let encryptor =
        cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &iv).map_err(|_| CryptoError::EncryptFailed)?;
    encryptor
        .encrypt_padded::<aes::cipher::block_padding::NoPadding>(&mut buffer, data.len() + pad)
        .map_err(|_| CryptoError::EncryptFailed)?;
    let encrypted_content = der::seq(&[
        &der::oid(DATA),
        &der::algorithm(AES256_CBC, Some(&der::octets(&iv))),
        &der::tlv(der::CONTEXT_PRIMITIVE_0, &buffer),
    ]);
    let enveloped = der::seq(&[&der::uint(&[0]), &der::set_of(infos), &encrypted_content]);
    Ok(der::seq(&[&der::oid(ENVELOPED_DATA), &der::tlv(der::CONTEXT_0, &enveloped)]))
}
