# ADR-0005 S/MIME：纯 Rust 原语，宽容读取，最小生成

日期：2026-12-16 · 状态：已采纳

## 背景

原系统的 `crypto/` 包用 pyca/cryptography 做原语，自己手写了宽容的 CMS 解析（`cms.py`），因为公司部署的
加密邮件是 3DES-CBC，供应商实现还有不合标准的结构（收件人放在 [0]/[2] 里、密文分段、eContent 多包一层）。
签名和验签也自己处理已签属性的重新编码。另外有几处没有调用者的代码（`peel_message`、`signed_data_summary`、
`encrypt_smime`、`RecipientCertificateStore`）。

## 决定

- 原语全部用 RustCrypto（rsa、aes、des、cbc、sha1/sha2、p256/p384、x509-cert、p12-keystore），不链接 OpenSSL，
  不引入 unsafe。
- CMS 读取保留手写的宽容解析（`der.rs` + `envelope.rs`），逐条对应原实现的变体处理；不用 `cms` crate
  （仍是预发布版，也不接受这些变体）。
- CMS 生成用自己的最小 DER 写入器，只产出标准结构：EnvelopedData 用 AES-256-CBC + RSA PKCS#1 v1.5 密钥传输；
  SignedData 用 SHA-256 + RSA PKCS#1 v1.5，已签属性含 contentType、signingTime、messageDigest、smimeCapabilities。
- 证书主题按原系统（pyca）的 RFC 4514 格式输出：RDN 倒序，常见属性短名，其余点分 OID。页面和旧数据里的主题字符串因此不变。
- 错误直接用 `hy_core::ErrorCode`，不另立错误类型。
- 兼容性靠夹具：`tests/fixtures/make_fixtures.py` 用原 Python 实现生成证书、PFX（AES 与旧 3DES 两种）、
  加密邮件和签名，Rust 测试必须解得开、验得过、结果字段一致。
- 无调用者的旧代码不移植。生成 S/MIME 邮件（MIME 外壳）属于写信，放到 hy-mail（B11）。

## 后果

- RSA PKCS#1 v1.5 解密有已知的时间侧信道（Marvin）。这里只解本机收到的邮件，不对外提供解密服务，不构成可被反复询问的预言机，接受此风险。
- 支持的签名算法：RSA PKCS#1 v1.5（SHA-1/224/256/384/512）、ECDSA P-256/P-384。SM2、RSA-PSS 报“无法验证”，不猜。
