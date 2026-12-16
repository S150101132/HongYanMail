//! 宽容的 DER 读取与最小的 DER 写入。
//!
//! 读取是手写的：供应商实现的 CMS 有不合标准的变体（内容多包一层显式标签、密文放在原始 [0] 里），
//! 严格的 ASN.1 库会直接拒绝。这里只做结构切分，不实现任何密码算法。
//! 写入只覆盖本 crate 生成签名和信封所需的几种类型。

/// 结构不对。上层一律换成固定的错误码，不外传细节。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DerError;

pub type DerResult<T> = Result<T, DerError>;

pub const INTEGER: u8 = 0x02;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;
pub const CONTEXT_0: u8 = 0xA0;
pub const CONTEXT_1: u8 = 0xA1;
pub const CONTEXT_2: u8 = 0xA2;
pub const CONTEXT_PRIMITIVE_0: u8 = 0x80;
pub const CONTEXT_PRIMITIVE_2: u8 = 0x82;

/// 一个元素：标签、内容、完整编码（含标签和长度）。
#[derive(Clone, Copy, Debug)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    pub raw: &'a [u8],
}

/// 读 `offset` 处的元素，返回它和下一个元素的位置。不接受不定长（不是 DER）。
pub fn element(data: &[u8], offset: usize) -> DerResult<(Tlv<'_>, usize)> {
    let tag = *data.get(offset).ok_or(DerError)?;
    let first = *data.get(offset + 1).ok_or(DerError)?;
    let mut start = offset + 2;
    let length = if first & 0x80 != 0 {
        let count = usize::from(first & 0x7F);
        if count == 0 || count > 8 {
            return Err(DerError);
        }
        let bytes = data.get(start..start + count).ok_or(DerError)?;
        start += count;
        bytes.iter().fold(0usize, |n, b| (n << 8) | usize::from(*b))
    } else {
        usize::from(first)
    };
    let end = start.checked_add(length).ok_or(DerError)?;
    let body = data.get(start..end).ok_or(DerError)?;
    Ok((Tlv { tag, body, raw: &data[offset..end] }, end))
}

/// 内容里依次排列的元素。
pub fn children(body: &[u8]) -> DerResult<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset < body.len() {
        let (tlv, next) = element(body, offset)?;
        out.push(tlv);
        offset = next;
    }
    Ok(out)
}

/// 第一个元素必须是 `tag`，返回它的内容。
pub fn expect(body: &[u8], tag: u8) -> DerResult<&[u8]> {
    let (tlv, _) = element(body, 0)?;
    if tlv.tag == tag { Ok(tlv.body) } else { Err(DerError) }
}

/// OID 的点分写法。子标识溢出、末字节仍带续位都按格式错误处理。
pub fn decode_oid(body: &[u8]) -> DerResult<String> {
    let mut arcs: Vec<u128> = Vec::new();
    let mut value: u128 = 0;
    let mut pending = false;
    for byte in body {
        if value >> 121 != 0 {
            return Err(DerError);
        }
        value = (value << 7) | u128::from(byte & 0x7F);
        pending = byte & 0x80 != 0;
        if !pending {
            arcs.push(value);
            value = 0;
        }
    }
    let (&first, rest) = arcs.split_first().ok_or(DerError)?;
    if pending {
        return Err(DerError);
    }
    let (root, second) = match first {
        0..40 => (0, first),
        40..80 => (1, first - 40),
        _ => (2, first - 80),
    };
    let mut parts = vec![root.to_string(), second.to_string()];
    parts.extend(rest.iter().map(u128::to_string));
    Ok(parts.join("."))
}

/// 去掉一层只含一个 SEQUENCE 的显式标签（RFC 5652 定义为隐式，供应商实现多包了一层）。
pub fn unwrap_explicit(body: &[u8]) -> &[u8] {
    match children(body) {
        Ok(inner) if inner.len() == 1 && inner[0].tag == SEQUENCE => inner[0].body,
        _ => body,
    }
}

/// 构造型分段最多展开的层数；更深的是恶意构造（递归会耗尽栈）。
const MAX_OCTET_DEPTH: usize = 32;

/// 隐式 [0]/[2] 包装里的原始 OCTET STRING 片段连起来（构造型逐层展开，限深）。
pub fn collect_octets(body: &[u8]) -> DerResult<Vec<u8>> {
    fn walk(body: &[u8], depth: usize, out: &mut Vec<u8>) -> DerResult<()> {
        if depth > MAX_OCTET_DEPTH {
            return Err(DerError);
        }
        for tlv in children(body)? {
            if tlv.tag & 0x20 != 0 && !matches!(tlv.tag, OCTET_STRING | CONTEXT_PRIMITIVE_0 | CONTEXT_PRIMITIVE_2) {
                walk(tlv.body, depth + 1, out)?;
            } else {
                out.extend_from_slice(tlv.body);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(body, 0, &mut out)?;
    Ok(out)
}

/// 大端无符号整数，去掉前导零；用于比较证书序列号。
pub fn magnitude(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    &bytes[start..]
}

// ---------------------------------------------------------------- 写入

pub fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = body.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(body);
    out
}

pub fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(SEQUENCE, &parts.concat())
}

/// DER 的 SET OF：成员按编码排序。
pub fn set_of(mut parts: Vec<Vec<u8>>) -> Vec<u8> {
    parts.sort();
    tlv(SET, &parts.concat())
}

pub fn oid(dotted: &str) -> Vec<u8> {
    let nums: Vec<u128> = dotted.split('.').filter_map(|n| n.parse().ok()).collect();
    let mut body = Vec::new();
    if let [a, b, rest @ ..] = nums.as_slice() {
        body.push((a * 40 + b) as u8);
        for n in rest {
            let mut chunk = vec![(n & 0x7F) as u8];
            let mut v = n >> 7;
            while v > 0 {
                chunk.push(0x80 | (v & 0x7F) as u8);
                v >>= 7;
            }
            body.extend(chunk.into_iter().rev());
        }
    }
    tlv(OID, &body)
}

/// 非负整数（大端字节），按 DER 去掉多余前导零、需要时补一个零。
pub fn uint(bytes: &[u8]) -> Vec<u8> {
    let m = magnitude(bytes);
    let mut body = Vec::with_capacity(m.len() + 1);
    if m.first().is_none_or(|b| b & 0x80 != 0) {
        body.push(0);
    }
    body.extend_from_slice(m);
    tlv(INTEGER, &body)
}

pub fn octets(body: &[u8]) -> Vec<u8> {
    tlv(OCTET_STRING, body)
}

/// 算法标识；`null` 为 true 时带 NULL 参数（RSA 习惯如此）。
pub fn algorithm(dotted: &str, params: Option<&[u8]>) -> Vec<u8> {
    match params {
        Some(p) => seq(&[&oid(dotted), p]),
        None => seq(&[&oid(dotted)]),
    }
}

pub fn null() -> Vec<u8> {
    vec![NULL, 0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_constructed_octets_are_refused_not_recursed() {
        let mut nested = tlv(OCTET_STRING, b"x");
        for _ in 0..10_000 {
            nested = tlv(CONTEXT_0, &nested);
        }
        assert_eq!(collect_octets(&nested), Err(DerError));
        let shallow = tlv(CONTEXT_0, &tlv(CONTEXT_0, &tlv(OCTET_STRING, b"ab")));
        assert_eq!(collect_octets(&shallow).ok(), Some(b"ab".to_vec()));
    }

    #[test]
    fn oid_edge_cases() {
        assert_eq!(decode_oid(&[0x2A, 0x86, 0x48]).ok().as_deref(), Some("1.2.840"));
        assert_eq!(decode_oid(&[0x88, 0x37]).ok().as_deref(), Some("2.999"));
        assert_eq!(decode_oid(&[0x2A, 0x86]), Err(DerError), "dangling continuation");
        assert_eq!(decode_oid(&[0xFF; 30]), Err(DerError), "overflow");
    }

    #[test]
    fn round_trips() {
        for dotted in ["1.2.840.113549.1.7.3", "2.16.840.1.101.3.4.1.42", "1.3.14.3.2.26"] {
            let encoded = oid(dotted);
            assert_eq!(decode_oid(expect(&encoded, OID).unwrap_or_default()).ok().as_deref(), Some(dotted));
        }
        let long = tlv(OCTET_STRING, &[7u8; 300]);
        let (t, next) = element(&long, 0).unwrap_or_else(|_| panic!("parse"));
        assert_eq!((t.body.len(), next, t.raw.len()), (300, long.len(), long.len()));
        assert_eq!(uint(&[0x80]), [INTEGER, 2, 0, 0x80]);
        assert_eq!(uint(&[0, 0, 5]), [INTEGER, 1, 5]);
        assert!(element(&[0x30, 0x80, 0, 0], 0).is_err(), "indefinite length is not DER");
        assert!(element(&[0x04, 0x05, 1], 0).is_err(), "truncated");
        assert_eq!(set_of(vec![vec![2], vec![1]]), [SET, 2, 1, 2]);
    }
}
