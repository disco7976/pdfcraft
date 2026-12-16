//! Certificate security (ISO 32000-2 §7.6.5, the public-key security handler): a document
//! encrypted for the people whose certificates it names, opened with one of their digital IDs
//! instead of a password.
//!
//! What is written: `/Filter /Adobe.PubSec /SubFilter /adbe.pkcs7.s5`, one crypt filter with AES-256
//! (`/CFM /AESV3`, `/V 5`), and per recipient a CMS EnvelopedData (RFC 5652) whose content, a
//! 20-byte random seed and the four permission bytes, is encrypted with AES-256-CBC under a key
//! sent with RSA (PKCS #1 v1.5) to the recipient's certificate. The file key is SHA-256 of the
//! seed and every recipient's envelope (§7.6.5.3). Strings and streams are encrypted with
//! AES-256-CBC under the file key, each with its own random IV; the file has no object streams,
//! so every string is encrypted where it stands.
//!
//! What is read: files encrypted this way or with AES-128 (`/AESV2`, `/V 4`), whose objects are not
//! in object streams. Recipients' keys must be RSA.

use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use craft_pkcs7::der::{explicit, oid, seq, tag, tlv, uint};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, SaveOptions};

use crate::der::Tlv;
use crate::{Certificate, DigitalId, SignError};

const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";
const DATA: &str = "1.2.840.113549.1.7.1";
const ENVELOPED_DATA: &str = "1.2.840.113549.1.7.3";
const AES256_CBC: &str = "2.16.840.1.101.3.4.1.42";
const AES128_CBC: &str = "2.16.840.1.101.3.4.1.2";
const AES192_CBC: &str = "2.16.840.1.101.3.4.1.22";
const DES_EDE3_CBC: &str = "1.2.840.113549.3.7";

/// The most recipients one document is encrypted for.
pub const MAX_RECIPIENTS: usize = 64;

#[cfg(not(target_arch = "wasm32"))]
fn random(n: usize) -> Result<Vec<u8>, SignError> {
    let mut v = vec![0u8; n];
    getrandom::fill(&mut v).map_err(|e| SignError::Crypto(format!("no randomness: {e}")))?;
    Ok(v)
}

#[cfg(target_arch = "wasm32")]
fn random(_: usize) -> Result<Vec<u8>, SignError> {
    Err(SignError::Unsupported("certificate security in the browser".into()))
}

fn sha256(parts: &[&[u8]]) -> Vec<u8> {
    crate::DigestAlg::Sha256.digest(parts)
}

/// AES-CBC with a random IV in front, as PDF encrypts (ISO 32000-2 §7.6.3.2).
fn aes_encrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>, SignError> {
    let iv = random(16)?;
    let bad = |_| SignError::Crypto("AES key".into());
    let ct = match key.len() {
        32 => cbc::Encryptor::<aes::Aes256>::new_from_slices(key, &iv).map_err(bad)?.encrypt_padded_vec::<Pkcs7>(data),
        16 => cbc::Encryptor::<aes::Aes128>::new_from_slices(key, &iv).map_err(bad)?.encrypt_padded_vec::<Pkcs7>(data),
        n => return Err(SignError::Crypto(format!("a {n}-byte AES key"))),
    };
    Ok([iv, ct].concat())
}

/// The reverse of [`aes_encrypt`]; data too short or badly padded gives none.
fn aes_decrypt(key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let (iv, ct) = data.split_at_checked(16)?;
    match key.len() {
        32 => cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv).ok()?.decrypt_padded_vec::<Pkcs7>(ct).ok(),
        16 => cbc::Decryptor::<aes::Aes128>::new_from_slices(key, iv).ok()?.decrypt_padded_vec::<Pkcs7>(ct).ok(),
        _ => None,
    }
}

/// The certificate's issuer, as encoded in it, and its serial number: what names the recipient.
fn issuer_and_serial(cert: &Certificate) -> Result<Vec<u8>, SignError> {
    let tbs = Tlv::parse_all(&cert.raw)?.children()?.into_iter().next().ok_or_else(|| SignError::Malformed("certificate".into()))?;
    let fields = tbs.children()?;
    // [0] version is optional: the serial is the first INTEGER.
    let at = fields.iter().position(|f| f.tag == tag::INTEGER).ok_or_else(|| SignError::Malformed("certificate serial".into()))?;
    let issuer = fields.get(at + 2).ok_or_else(|| SignError::Malformed("certificate issuer".into()))?;
    Ok(seq(&[issuer.raw, &tlv(tag::INTEGER, fields[at].value)]))
}

/// The certificate's RSA public key as a SubjectPublicKeyInfo.
fn rsa_spki(cert: &Certificate) -> Result<Vec<u8>, SignError> {
    let crate::PublicKey::Rsa { n, e } = &cert.public_key else {
        return Err(SignError::Unsupported(format!("certificate security for {} keys (RSA only)", cert.public_key.describe())));
    };
    let key = seq(&[&uint(n), &uint(e)]);
    let bits = tlv(tag::BIT_STRING, &[&[0u8][..], &key].concat());
    Ok(seq(&[&seq(&[&oid(RSA_ENCRYPTION), &tlv(tag::NULL, &[])]), &bits]))
}

#[cfg(not(target_arch = "wasm32"))]
fn rsa_encrypt(cert: &Certificate, plain: &[u8]) -> Result<Vec<u8>, SignError> {
    use aws_lc_rs::rsa::{Pkcs1PublicEncryptingKey, PublicEncryptingKey};
    let key = PublicEncryptingKey::from_der(&rsa_spki(cert)?).map_err(|e| SignError::Crypto(format!("recipient key: {e}")))?;
    let key = Pkcs1PublicEncryptingKey::new(key).map_err(|_| SignError::Crypto("recipient key".into()))?;
    let mut out = vec![0u8; key.ciphertext_size()];
    let n = key.encrypt(plain, &mut out).map_err(|_| SignError::Crypto("RSA encryption failed".into()))?.len();
    out.truncate(n);
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
fn rsa_encrypt(cert: &Certificate, _: &[u8]) -> Result<Vec<u8>, SignError> {
    rsa_spki(cert)?;
    Err(SignError::Unsupported("certificate security in the browser".into()))
}

#[cfg(not(target_arch = "wasm32"))]
fn rsa_decrypt(id: &DigitalId, ct: &[u8]) -> Option<Vec<u8>> {
    use aws_lc_rs::rsa::{Pkcs1PrivateDecryptingKey, PrivateDecryptingKey};
    let key = Pkcs1PrivateDecryptingKey::new(PrivateDecryptingKey::from_pkcs8(&id.key.pkcs8).ok()?).ok()?;
    let mut out = vec![0u8; key.key_size_bytes()];
    let n = key.decrypt(ct, &mut out).ok()?.len();
    out.truncate(n);
    Some(out)
}

#[cfg(target_arch = "wasm32")]
fn rsa_decrypt(_: &DigitalId, _: &[u8]) -> Option<Vec<u8>> {
    None
}

/// A CMS EnvelopedData holding `content` for each of `certs`.
fn envelope(certs: &[&Certificate], content: &[u8]) -> Result<Vec<u8>, SignError> {
    let cek = random(32)?;
    let mut infos = Vec::with_capacity(certs.len());
    for cert in certs {
        let encrypted_key = rsa_encrypt(cert, &cek)?;
        infos.push(seq(&[
            &uint(&[0]),
            &issuer_and_serial(cert)?,
            &seq(&[&oid(RSA_ENCRYPTION), &tlv(tag::NULL, &[])]),
            &tlv(tag::OCTET_STRING, &encrypted_key),
        ]));
    }
    let sealed = aes_encrypt(&cek, content)?;
    let (iv, body) = sealed.split_at(16);
    let infos: Vec<&[u8]> = infos.iter().map(Vec::as_slice).collect();
    let encrypted = seq(&[&oid(DATA), &seq(&[&oid(AES256_CBC), &tlv(tag::OCTET_STRING, iv)]), &tlv(tag::ctx_prim(0), body)]);
    let enveloped = seq(&[&uint(&[0]), &tlv(tag::SET, &infos.concat()), &encrypted]);
    Ok(seq(&[&oid(ENVELOPED_DATA), &explicit(0, &enveloped)]))
}

/// The content of `envelope` when `id` is one of its recipients.
fn open_envelope(envelope: &[u8], id: &DigitalId) -> Option<Vec<u8>> {
    let info = Tlv::parse_all_ber(envelope).ok()?.children().ok()?;
    if info.first()?.oid().ok()? != ENVELOPED_DATA {
        return None;
    }
    let enveloped = info.get(1)?.inner().ok()?.children().ok()?;
    let recipients = enveloped.iter().find(|t| t.tag == tag::SET)?.children().ok()?;
    let content = enveloped.iter().rev().find(|t| t.tag == tag::SEQUENCE)?.children().ok()?;
    let alg = content.get(1)?.children().ok()?;
    let iv = alg.get(1)?.octets("IV").ok()?;
    let body = content.get(2)?;
    let body = if body.tag == tag::ctx_prim(0) { body.value.to_vec() } else { body.inner().ok()?.octets("content").ok()?.into_owned() };
    let mine = issuer_and_serial(&id.certificate).ok();
    for r in recipients {
        let fields = r.children().ok()?;
        // KeyTransRecipientInfo: version, rid, algorithm, encryptedKey. Others aren't for an RSA ID.
        if fields.len() != 4 || fields[1].tag != tag::SEQUENCE {
            continue;
        }
        if mine.as_deref().is_some_and(|m| m != fields[1].raw) {
            continue;
        }
        let Some(cek) = fields[3].octets("key").ok().and_then(|k| rsa_decrypt(id, &k)) else { continue };
        let plain = match alg.first()?.oid().ok()?.as_str() {
            AES256_CBC | AES128_CBC => aes_decrypt(&cek, &[&iv[..], &body].concat()),
            AES192_CBC => cbc::Decryptor::<aes::Aes192>::new_from_slices(&cek, &iv).ok()?.decrypt_padded_vec::<Pkcs7>(&body).ok(),
            DES_EDE3_CBC => cbc::Decryptor::<des::TdesEde3>::new_from_slices(&cek, &iv).ok()?.decrypt_padded_vec::<Pkcs7>(&body).ok(),
            _ => None,
        };
        if plain.is_some() {
            return plain;
        }
    }
    None
}

/// What the recipients may do, as the Standard handler's `/P` (ISO 32000-2 Table 22). All bits:
/// certificate security here restricts nothing beyond who can open the file.
pub const ALL_PERMISSIONS: i32 = -4;

/// What runs over every object: its strings and its stream, encrypted or decrypted.
fn transform(o: &Object, f: &dyn Fn(&[u8]) -> Option<Vec<u8>>, in_signature: bool) -> Option<Object> {
    Some(match o {
        Object::String(s) => Object::String(PdfString { bytes: f(&s.bytes)?, ..s.clone() }),
        Object::Array(list) => Object::Array(list.iter().map(|x| transform(x, f, false)).collect::<Option<_>>()?),
        Object::Dict(d) => Object::Dict(transform_dict(d, f, in_signature)?),
        Object::Stream(s) => {
            let mut s = s.clone();
            s.dict = transform_dict(&s.dict, f, false)?;
            s.raw = f(&s.raw)?.into();
            Object::Stream(s)
        }
        other => other.clone(),
    })
}

fn transform_dict(d: &Dict, f: &dyn Fn(&[u8]) -> Option<Vec<u8>>, _: bool) -> Option<Dict> {
    // A signature's /Contents is never encrypted (ISO 32000-2 §7.6.2).
    let signature = d.name(b"Type") == Some(b"Sig") || d.get(b"ByteRange").is_some();
    let mut out = Dict::new();
    for (k, v) in d.iter() {
        let v = if signature && k.as_slice() == b"Contents" { v.clone() } else { transform(v, f, signature)? };
        out.set(k.clone(), v);
    }
    Some(out)
}

/// Objects the encryption leaves alone: cross-reference and object streams, which a full save
/// without object streams doesn't write, and the metadata stream when `metadata` is false.
fn skipped(o: &Object) -> bool {
    matches!(o, Object::Stream(s) if matches!(s.dict.name(b"Type"), Some(b"XRef" | b"ObjStm")))
}

/// `doc`, which must not be encrypted, saved in full and encrypted for `recipients`.
pub fn encrypt(doc: &Document, recipients: &[Certificate]) -> Result<Vec<u8>, SignError> {
    if recipients.is_empty() || recipients.len() > MAX_RECIPIENTS {
        return Err(SignError::Unsupported(format!("encrypting for {} recipients (1 to {MAX_RECIPIENTS})", recipients.len())));
    }
    if doc.trailer().get(b"Encrypt").is_some() {
        return Err(SignError::Unsupported("certificate security on a document that is already encrypted: remove its security first".into()));
    }
    let mut content = random(20)?;
    content.extend(ALL_PERMISSIONS.to_be_bytes());
    let certs: Vec<&Certificate> = recipients.iter().collect();
    // One envelope holding every recipient: what Acrobat writes too.
    let envelope = envelope(&certs, &content)?;
    let key = sha256(&[&content[..20], &envelope]);
    let f = |b: &[u8]| aes_encrypt(&key, b).ok();
    let mut out = doc.clone();
    for n in doc.object_numbers() {
        let r = ObjRef::new(n, doc.generation(n));
        let o = doc.get(r);
        if skipped(&o) {
            continue;
        }
        let Some(t) = transform(&o, &f, false) else { return Err(SignError::Crypto("encrypting an object".into())) };
        out.set_existing(r, t).map_err(|e| SignError::Malformed(e.to_string()))?;
    }
    let mut filter = Dict::new();
    filter.set(b"Type".to_vec(), Object::name("CryptFilter"));
    filter.set(b"CFM".to_vec(), Object::name("AESV3"));
    filter.set(b"Length".to_vec(), Object::Int(256));
    filter.set(b"Recipients".to_vec(), Object::Array(vec![Object::String(PdfString { bytes: envelope, hex: true })]));
    filter.set(b"EncryptMetadata".to_vec(), Object::Bool(true));
    let mut cf = Dict::new();
    cf.set(b"DefaultCryptFilter".to_vec(), Object::Dict(filter));
    let mut enc = Dict::new();
    enc.set(b"Filter".to_vec(), Object::name("Adobe.PubSec"));
    enc.set(b"SubFilter".to_vec(), Object::name("adbe.pkcs7.s5"));
    enc.set(b"V".to_vec(), Object::Int(5));
    enc.set(b"Length".to_vec(), Object::Int(256));
    enc.set(b"CF".to_vec(), Object::Dict(cf));
    enc.set(b"StmF".to_vec(), Object::name("DefaultCryptFilter"));
    enc.set(b"StrF".to_vec(), Object::name("DefaultCryptFilter"));
    let enc = out.add(Object::Dict(enc));
    out.trailer_mut().set(b"Encrypt".to_vec(), Object::Ref(enc));
    // AES-256 is an extension to PDF 1.7 (level 3 and later): say so, as the Standard handler's does.
    if let Some(root) = out.root() {
        let mut adbe = Dict::new();
        adbe.set(b"BaseVersion".to_vec(), Object::name("1.7"));
        adbe.set(b"ExtensionLevel".to_vec(), Object::Int(8));
        let mut ext = Dict::new();
        ext.set(b"ADBE".to_vec(), Object::Dict(adbe));
        out.update_dict(root, |c| c.set(b"Extensions".to_vec(), Object::Dict(ext))).map_err(|e| SignError::Malformed(e.to_string()))?;
    }
    let opts = SaveOptions { object_streams: false, mod_date: None, ..SaveOptions::default() };
    pdfcraft_cos::write_full(&out, &opts).map_err(|e| SignError::Malformed(e.to_string()))
}

/// Whether `bytes` are a PDF encrypted with certificate security.
pub fn is_certificate_encrypted(bytes: &[u8]) -> bool {
    encrypt_key_spots(bytes).next().is_some() && bytes.windows(12).any(|w| w == b"Adobe.PubSec")
}

/// Where the trailer and cross-reference stream dictionaries name `/Encrypt`.
fn encrypt_key_spots(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let key = b"/Encrypt";
    bytes
        .windows(key.len())
        .enumerate()
        .filter(move |(i, w)| {
            *w == key && bytes.get(i + key.len()).is_some_and(|c| !c.is_ascii_alphanumeric()) && {
                let before = &bytes[i.saturating_sub(4096)..*i];
                before.windows(7).any(|t| t == b"trailer") || before.windows(5).any(|t| t == b"/XRef")
            }
        })
        .map(|(i, _)| i)
}

/// The document `bytes`, encrypted with certificate security for `id`, decrypted: a PDF without
/// security. `Ok(None)` when `id` isn't one of its recipients.
pub fn decrypt(bytes: &[u8], id: &DigitalId) -> Result<Option<Vec<u8>>, SignError> {
    // Read the file as if unencrypted, then decrypt what it holds.
    let mut plain = bytes.to_vec();
    for at in encrypt_key_spots(bytes).collect::<Vec<_>>() {
        plain[at + 1..at + 8].copy_from_slice(b"Encrxpt");
    }
    let doc = Document::open(std::sync::Arc::new(plain)).map_err(|e| SignError::Malformed(e.to_string()))?;
    let enc = doc.trailer().get(b"Encrxpt").map(|e| doc.resolve(e)).and_then(|e| e.as_dict().cloned());
    let Some(enc) = enc.filter(|e| e.name(b"Filter") == Some(b"Adobe.PubSec")) else {
        return Err(SignError::Unsupported("the file isn't encrypted with certificate security".into()));
    };
    let v = enc.get(b"V").and_then(|v| doc.resolve(v).as_int()).unwrap_or(0);
    let filter = enc
        .get(b"CF")
        .map(|c| doc.resolve(c))
        .and_then(|c| c.as_dict().cloned())
        .and_then(|cf| cf.get(b"DefaultCryptFilter").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()));
    let cfm = filter.as_ref().and_then(|f| f.name(b"CFM").map(<[u8]>::to_vec));
    let recipients = filter
        .as_ref()
        .and_then(|f| f.get(b"Recipients").cloned())
        .or_else(|| enc.get(b"Recipients").cloned())
        .map(|r| doc.resolve(&r))
        .map(|r| match &*r {
            Object::Array(list) => list.iter().filter_map(|x| doc.resolve(x).as_string().map(|s| s.bytes.clone())).collect(),
            Object::String(s) => vec![s.bytes.clone()],
            _ => Vec::new(),
        })
        .unwrap_or_default();
    let metadata = filter.as_ref().and_then(|f| f.get(b"EncryptMetadata")).is_none_or(|m| !matches!(&*doc.resolve(m), Object::Bool(false)));
    let Some(content) = recipients.iter().find_map(|r| open_envelope(r, id)) else { return Ok(None) };
    let seed = content.get(..20).ok_or_else(|| SignError::Malformed("certificate security envelope".into()))?;
    let mut parts: Vec<&[u8]> = vec![seed];
    parts.extend(recipients.iter().map(Vec::as_slice));
    let tail = [0xFFu8; 4];
    if !metadata {
        parts.push(&tail);
    }
    let (key, per_object) = match (v, cfm.as_deref()) {
        (5, Some(b"AESV3")) => (sha256(&parts), false),
        (4, Some(b"AESV2")) => (crate::DigestAlg::Sha1.digest(&parts)[..16].to_vec(), true),
        _ => return Err(SignError::Unsupported("certificate security other than AES-128 or AES-256".into())),
    };
    let mut out = doc.clone();
    for n in doc.object_numbers() {
        let r = ObjRef::new(n, doc.generation(n));
        let o = doc.get(r);
        if skipped(&o) || doc.trailer().get(b"Encrxpt") == Some(&Object::Ref(r)) {
            continue;
        }
        if !metadata && matches!(&*o, Object::Stream(s) if s.dict.name(b"Type") == Some(b"Metadata")) {
            continue;
        }
        let object_key = if per_object {
            // ISO 32000-2 Algorithm 1: the file key, the object's number and generation, and "sAlT".
            let mut m = key.clone();
            m.extend(&n.to_le_bytes()[..3]);
            m.extend(&r.generation.to_le_bytes());
            m.extend(b"sAlT");
            {
                use md5::Digest as _;
                md5::Md5::digest(&m).to_vec()
            }
        } else {
            key.clone()
        };
        let f = |b: &[u8]| aes_decrypt(&object_key, b).or_else(|| b.is_empty().then(Vec::new));
        let Some(t) = transform(&o, &f, false) else {
            return Err(SignError::Unsupported("certificate-encrypted files whose objects are in object streams".into()));
        };
        out.set_existing(r, t).map_err(|e| SignError::Malformed(e.to_string()))?;
    }
    out.trailer_mut().remove(b"Encrxpt");
    let opts = SaveOptions { object_streams: false, mod_date: None, ..SaveOptions::default() };
    pdfcraft_cos::write_full(&out, &opts).map(Some).map_err(|e| SignError::Malformed(e.to_string()))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn id(name: &str) -> Option<DigitalId> {
        let key = crate::PrivateKey::generate_rsa(2048).ok()?;
        let now = crate::Time::from_unix(1_700_000_000);
        let certificate = Certificate::self_signed(&crate::Name::build(name, "", "", "", "TW"), &key, now, 1, &[7]).ok()?;
        Some(DigitalId { key, certificate, chain: Vec::new(), friendly_name: None })
    }

    fn one_page() -> Option<Document> {
        let content = "BT /F1 12 Tf 10 10 Td (Secret plan) Tj ET";
        let pdf = format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >> endobj\n4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n5 0 obj << /Title (Quarterly) >> endobj\ntrailer << /Root 1 0 R /Info 5 0 R >>\n%%EOF",
            content.len()
        );
        Document::open(std::sync::Arc::new(pdf.into_bytes())).ok()
    }

    #[test]
    fn only_a_recipient_opens_the_document_and_gets_its_content_back() {
        let (alice, mallory) = (id("Alice").unwrap(), id("Mallory").unwrap());
        let sealed = encrypt(&one_page().unwrap(), std::slice::from_ref(&alice.certificate)).unwrap();
        assert!(is_certificate_encrypted(&sealed));
        assert!(!sealed.windows(11).any(|w| w == b"Secret plan"), "the content is encrypted");
        assert!(decrypt(&sealed, &mallory).unwrap().is_none());
        let opened = decrypt(&sealed, &alice).unwrap().unwrap();
        assert!(!is_certificate_encrypted(&opened));
        let doc = Document::open(std::sync::Arc::new(opened)).unwrap();
        let page = pdfcraft_model::pages(&doc)[0].clone();
        let contents = doc.resolve(page.dict.get(b"Contents").unwrap());
        let Object::Stream(s) = &*contents else { panic!("no content stream") };
        assert!(s.raw.windows(11).any(|w| w == b"Secret plan"));
    }

    #[test]
    fn a_certificate_without_an_rsa_key_is_refused() {
        let key = crate::PrivateKey::generate_p256().unwrap();
        let cert =
            Certificate::self_signed(&crate::Name::build("Bob", "", "", "", ""), &key, crate::Time::from_unix(1_700_000_000), 1, &[9]).unwrap();
        assert!(encrypt(&one_page().unwrap(), &[cert]).is_err());
    }
}
