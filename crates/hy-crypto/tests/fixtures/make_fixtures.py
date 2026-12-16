"""Generate S/MIME fixtures with the ORIGINAL Python implementation (read-only import).

Run with the installed Python and PYTHONPATH pointing at the original repo's site-packages and source:
  PYTHONPATH="D:/workspace/redocoreemail/.venv/Lib/site-packages;D:/workspace/redocoreemail" python make_fixtures.py
Everything is synthetic: generated keys, example.invalid addresses, a test-only PFX password.
"""
import base64, datetime, json, pathlib, sys
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
from cryptography.x509.oid import NameOID, ExtendedKeyUsageOID
from coremail_desktop.crypto.backend import describe, encrypt_smime, encrypt_envelope_der
from coremail_desktop.crypto.signature import sign_opaque, sign_detached
from coremail_desktop.crypto.service import CryptoService

OUT = pathlib.Path(__file__).parent
PASSWORD = 'hongyan-test'  # test-only value
NOW = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)


def make(name, email, usage=True):
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name), x509.NameAttribute(NameOID.EMAIL_ADDRESS, email)])
    builder = (x509.CertificateBuilder().subject_name(subject).issuer_name(subject).public_key(key.public_key())
               .serial_number(x509.random_serial_number()).not_valid_before(NOW).not_valid_after(NOW + datetime.timedelta(days=3650))
               .add_extension(x509.SubjectAlternativeName([x509.RFC822Name(email)]), critical=False)
               .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False))
    if usage:
        builder = (builder.add_extension(x509.KeyUsage(True, False, True, False, False, False, False, False, False), critical=True)
                   .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.EMAIL_PROTECTION]), critical=False))
    else:
        builder = builder.add_extension(x509.KeyUsage(False, False, False, False, True, False, False, False, False), critical=True)
    return key, builder.sign(key, hashes.SHA256())


def pfx(key, cert, legacy):
    if legacy:
        enc = (serialization.PrivateFormat.PKCS12.encryption_builder()
               .key_cert_algorithm(pkcs12.PBES.PBESv1SHA1And3KeyTripleDESCBC).hmac_hash(hashes.SHA1()).build(PASSWORD.encode()))
    else:
        enc = serialization.BestAvailableEncryption(PASSWORD.encode())
    return pkcs12.serialize_key_and_certificates(b'alice', key, cert, None, enc)


alice_key, alice = make('Alice Test', 'alice@example.invalid')
bob_key, bob = make('Bob Test', 'bob@example.invalid')
_, nouse = make('No Encrypt', 'nouse@example.invalid', usage=False)
der = lambda c: c.public_bytes(serialization.Encoding.DER)
(OUT / 'alice.pfx').write_bytes(pfx(alice_key, alice, legacy=False))
(OUT / 'alice-legacy.pfx').write_bytes(pfx(alice_key, alice, legacy=True))
(OUT / 'bob.pfx').write_bytes(pfx(bob_key, bob, legacy=False))
(OUT / 'alice.cer').write_bytes(der(alice))
(OUT / 'bob.cer').write_bytes(der(bob))
(OUT / 'nouse.cer').write_bytes(der(nouse))

inner = b'Content-Type: text/plain; charset=utf-8\r\n\r\nhello from fixtures\r\n'
alice_info = describe(alice, 'own_key')
(OUT / 'to-alice.eml').write_bytes(encrypt_smime(inner, (alice_info,)))
(OUT / 'to-alice-aes256.der').write_bytes(encrypt_envelope_der(inner, (alice_info,)))
opaque = sign_opaque(inner, alice, alice_key)
(OUT / 'signed-opaque.der').write_bytes(opaque)
(OUT / 'signed-detached.der').write_bytes(sign_detached(inner, alice, alice_key))
signed_entity = (b'Content-Type: application/pkcs7-mime; smime-type=signed-data; name=smime.p7m\r\n'
                 b'Content-Transfer-Encoding: base64\r\n\r\n' + base64.encodebytes(opaque).replace(b'\n', b'\r\n'))
(OUT / 'signed-then-encrypted.eml').write_bytes(encrypt_smime(signed_entity, (alice_info,)))

service = CryptoService()
service.unlock_bytes((OUT / 'alice.pfx').read_bytes(), PASSWORD)
result = service.decrypt((OUT / 'signed-then-encrypted.eml').read_bytes(), 'alice@example.invalid')
expected = {'inner': inner.decode(), 'alice_fingerprint': alice_info.fingerprint, 'alice_subject': alice_info.subject,
            'signed_then_encrypted': {'format': result.format, 'status': result.signature_status, 'mime': result.mime_bytes.decode()},
            'signature': result.signature.to_dict()}
(OUT / 'expected.json').write_text(json.dumps(expected, ensure_ascii=False, indent=1), encoding='utf-8')
print('ok')
