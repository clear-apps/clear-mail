//! S/MIME (RFC 8551) on RustCrypto CMS: identities from .p12/.pfx (RSA, or EC P-256/P-384),
//! detached signatures (RSA PKCS#1 v1.5 or ECDSA), enveloped data (AES-CBC; RSA key transport or
//! ECDH key agreement, RFC 5753), decryption (AES / 3DES), signature and certificate-chain checks
//! against the operating system's trusted roots. Pure functions.
use std::sync::OnceLock;

use cms::builder::{
    create_signing_time_attribute, ContentEncryptionAlgorithm, EnvelopedDataBuilder, KeyEncryptionInfo, KeyTransRecipientInfoBuilder,
    SignedDataBuilder, SignerInfoBuilder,
};
use cms::cert::{CertificateChoices, IssuerAndSerialNumber};
use cms::content_info::ContentInfo;
use cms::enveloped_data::{EnvelopedData, RecipientIdentifier, RecipientInfo};
use cms::builder::{RecipientInfoBuilder, RecipientInfoType};
use cms::content_info::CmsVersion;
use crate::ec::{self, EcSecret};
use cms::signed_data::{EncapsulatedContentInfo, SignedData, SignerIdentifier};
use const_oid::db::{rfc5911, rfc5912};
use const_oid::ObjectIdentifier;
use der::asn1::OctetString;
use der::{Any, Decode, Encode};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::{Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use serde::Serialize;
use sha2::{Digest, Sha256, Sha384, Sha512};
use spki::AlgorithmIdentifierOwned;
use x509_cert::Certificate;

use crate::error::{MailError, Result};

/// The CSPRNG the CMS builders take (rand_core 0.10).
type Rng10 = rand10::rngs::ThreadRng;

fn err(e: impl std::fmt::Display) -> MailError {
    MailError::Other(format!("S/MIME: {e}"))
}

const DES_EDE3_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.3.7");
const EMAIL_ADDRESS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.1");
const COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
const SUBJECT_ALT_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.17");

/// A private key from a .p12/.pfx.
#[derive(Clone)]
pub enum PrivKey {
    Rsa(RsaPrivateKey),
    Ec(EcSecret),
}

impl PrivKey {
    /// PKCS#8 DER (to rebuild a .p12, e.g. in tests).
    pub fn to_pkcs8_der(&self) -> Result<Vec<u8>> {
        match self {
            PrivKey::Rsa(k) => {
                use rsa::pkcs8::EncodePrivateKey;
                Ok(k.to_pkcs8_der().map_err(err)?.as_bytes().to_vec())
            }
            PrivKey::Ec(k) => k.to_pkcs8_der().ok_or_else(|| err("cannot export the key")),
        }
    }
}

/// Our own certificate + private key (from a .p12/.pfx).
#[derive(Clone)]
pub struct Identity {
    pub key: PrivKey,
    pub cert: Certificate,
    /// Intermediate certificates shipped in the .p12, sent along with signatures.
    pub chain: Vec<Certificate>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CertInfo {
    /// SHA-256 of the certificate, hex.
    pub fingerprint: String,
    pub emails: Vec<String>,
    pub subject: String,
    pub issuer: String,
    pub not_before: i64,
    pub not_after: i64,
}

pub fn cert_der(c: &Certificate) -> Vec<u8> {
    c.to_der().unwrap_or_default()
}

pub fn parse_cert(der: &[u8]) -> Result<Certificate> {
    Certificate::from_der(der).map_err(err)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn name_part(name: &x509_cert::name::Name, oid: ObjectIdentifier) -> Option<String> {
    name.iter()
        .find(|a| a.oid == oid)
        .and_then(|a| std::str::from_utf8(a.value.value()).ok().map(str::to_string))
}

fn display_name(name: &x509_cert::name::Name) -> String {
    name_part(name, COMMON_NAME).unwrap_or_else(|| name.to_string())
}

pub fn info(c: &Certificate) -> CertInfo {
    let tbs = &c.tbs_certificate();
    let mut emails: Vec<String> = vec![];
    for ext in tbs.extensions().into_iter().flatten() {
        if ext.extn_id == SUBJECT_ALT_NAME {
            if let Ok(san) = x509_cert::ext::pkix::SubjectAltName::from_der(ext.extn_value.as_bytes()) {
                for n in san.0 {
                    if let x509_cert::ext::pkix::name::GeneralName::Rfc822Name(m) = n {
                        emails.push(m.to_string().to_lowercase());
                    }
                }
            }
        }
    }
    if let Some(e) = name_part(tbs.subject(), EMAIL_ADDRESS) {
        let e = e.to_lowercase();
        if !emails.contains(&e) {
            emails.push(e);
        }
    }
    CertInfo {
        fingerprint: hex(&Sha256::digest(cert_der(c))),
        emails,
        subject: display_name(tbs.subject()),
        issuer: display_name(tbs.issuer()),
        not_before: tbs.validity().not_before.to_unix_duration().as_secs() as i64,
        not_after: tbs.validity().not_after.to_unix_duration().as_secs() as i64,
    }
}

fn rsa_public(c: &Certificate) -> Result<RsaPublicKey> {
    let spki = c.tbs_certificate().subject_public_key_info().to_der().map_err(err)?;
    RsaPublicKey::from_public_key_der(&spki).map_err(|_| err("unsupported certificate key (RSA, P-256 and P-384 are supported)"))
}

/// Does `c` carry the public half of `key`?
fn cert_matches(c: &Certificate, key: &PrivKey) -> bool {
    match key {
        PrivKey::Rsa(k) => rsa_public(c).map(|p| p == k.to_public_key()).unwrap_or(false),
        PrivKey::Ec(k) => c.tbs_certificate().subject_public_key_info().subject_public_key.raw_bytes() == k.public_point().as_slice(),
    }
}

/// Load an identity from a .p12/.pfx file.
pub fn load_p12(data: &[u8], password: &str) -> Result<Identity> {
    let ks = p12_keystore::KeyStore::from_pkcs12(data, password, p12_keystore::Pkcs12ImportPolicy::Relaxed)
        .map_err(|_| err("can't open the file: wrong password or not a .p12/.pfx"))?;
    let (_, chain) = ks.private_key_chain().ok_or_else(|| err("the file has no private key"))?;
    let der = chain.key().as_der();
    let key = match RsaPrivateKey::from_pkcs8_der(der) {
        Ok(k) => PrivKey::Rsa(k),
        Err(_) => PrivKey::Ec(EcSecret::from_pkcs8(der).ok_or_else(|| err("unsupported key type (RSA, P-256 and P-384 are supported)"))?),
    };
    let certs: Vec<Certificate> = chain.certs().iter().filter_map(|c| Certificate::from_der(c.as_der()).ok()).collect();
    let idx = certs.iter().position(|c| cert_matches(c, &key)).ok_or_else(|| err("no certificate matches the private key"))?;
    let mut certs = certs;
    let cert = certs.remove(idx);
    Ok(Identity { key, cert, chain: certs })
}

pub fn issuer_serial(c: &Certificate) -> IssuerAndSerialNumber {
    IssuerAndSerialNumber { issuer: c.tbs_certificate().issuer().clone(), serial_number: c.tbs_certificate().serial_number().clone() }
}

/// Detached signature (application/pkcs7-signature) over `data`, DER.
pub fn sign_detached(id: &Identity, data: &[u8]) -> Result<Vec<u8>> {
    let content = EncapsulatedContentInfo { econtent_type: rfc5911::ID_DATA, econtent: None };
    // P-384 keys sign with SHA-384 (RFC 5753); everything else with SHA-256.
    let (alg_oid, digest) = match &id.key {
        PrivKey::Ec(EcSecret::P384(_)) => (rfc5912::ID_SHA_384, Sha384::digest(data).to_vec()),
        _ => (rfc5912::ID_SHA_256, Sha256::digest(data).to_vec()),
    };
    let alg = AlgorithmIdentifierOwned { oid: alg_oid, parameters: None };
    let sid = || SignerIdentifier::IssuerAndSerialNumber(issuer_serial(&id.cert));
    let mut sd = SignedDataBuilder::new(&content);
    sd.add_digest_algorithm(alg.clone()).map_err(err)?;
    for c in std::iter::once(&id.cert).chain(id.chain.iter()) {
        sd.add_certificate(CertificateChoices::Certificate(c.clone())).map_err(err)?;
    }
    let time = create_signing_time_attribute().map_err(err)?;
    match &id.key {
        PrivKey::Rsa(k) => {
            let signer = rsa::pkcs1v15::SigningKey::<Sha256>::new(k.clone());
            let mut si = SignerInfoBuilder::new(sid(), alg, &content, Some(&digest)).map_err(err)?;
            si.add_signed_attribute(time).map_err(err)?;
            sd.add_signer_info::<rsa::pkcs1v15::SigningKey<Sha256>, rsa::pkcs1v15::Signature>(si, &signer).map_err(err)?;
        }
        PrivKey::Ec(EcSecret::P256(k)) => {
            let signer = p256::ecdsa::SigningKey::from(k.clone());
            let mut si = SignerInfoBuilder::new(sid(), alg, &content, Some(&digest)).map_err(err)?;
            si.add_signed_attribute(time).map_err(err)?;
            sd.add_signer_info::<p256::ecdsa::SigningKey, p256::ecdsa::DerSignature>(si, &signer).map_err(err)?;
        }
        PrivKey::Ec(EcSecret::P384(k)) => {
            let signer = p384::ecdsa::SigningKey::from(k.clone());
            let mut si = SignerInfoBuilder::new(sid(), alg, &content, Some(&digest)).map_err(err)?;
            si.add_signed_attribute(time).map_err(err)?;
            sd.add_signer_info::<p384::ecdsa::SigningKey, p384::ecdsa::DerSignature>(si, &signer).map_err(err)?;
        }
    }
    sd.build().map_err(err)?.to_der().map_err(err)
}

/// ECDH recipient (RFC 5753) plugged into the CMS EnvelopedData builder.
struct EcRecipient<'a>(&'a Certificate);

impl RecipientInfoBuilder for EcRecipient<'_> {
    type Rng = Rng10;
    fn recipient_info_type(&self) -> RecipientInfoType {
        RecipientInfoType::Kari
    }
    fn recipient_info_version(&self) -> CmsVersion {
        CmsVersion::V3
    }
    fn build_with_rng(&mut self, cek: &[u8], _rng: &mut Rng10) -> std::result::Result<RecipientInfo, cms::builder::Error> {
        ec::kari_for(self.0, issuer_serial(self.0), cek).ok_or_else(|| cms::builder::Error::Builder("ECDH key agreement failed".into()))
    }
}

/// Enveloped data (application/pkcs7-mime; smime-type=enveloped-data), AES-256-CBC, DER.
pub fn encrypt(recipients: &[Certificate], data: &[u8]) -> Result<Vec<u8>> {
    let mut b = EnvelopedDataBuilder::<Rng10>::new(None, data, ContentEncryptionAlgorithm::Aes256Cbc, None).map_err(err)?;
    for c in recipients {
        if ec::is_ec(c) {
            b.add_recipient_info(EcRecipient(c)).map_err(err)?;
            continue;
        }
        let ri = KeyTransRecipientInfoBuilder::<Rng10>::new(RecipientIdentifier::IssuerAndSerialNumber(issuer_serial(c)), KeyEncryptionInfo::Rsa(rsa_public(c)?))
            .map_err(err)?;
        b.add_recipient_info(ri).map_err(err)?;
    }
    let ed = b.build_with_rng(&mut rand10::rng()).map_err(err)?;
    ContentInfo { content_type: rfc5911::ID_ENVELOPED_DATA, content: Any::encode_from(&ed).map_err(err)? }.to_der().map_err(err)
}

fn content_info(der: &[u8]) -> Result<ContentInfo> {
    match ContentInfo::from_der(der) {
        Ok(ci) => Ok(ci),
        // Outlook / Windows CryptoAPI often write BER (indefinite lengths, chunked octet strings).
        Err(_) => ContentInfo::from_der(&ber_to_der(der).ok_or_else(|| err("not a CMS message"))?).map_err(err),
    }
}

pub fn is_enveloped(der: &[u8]) -> bool {
    content_info(der).map(|c| c.content_type == rfc5911::ID_ENVELOPED_DATA).unwrap_or(false)
}

/// Decrypt enveloped data with whichever of our identities it was encrypted to.
pub fn decrypt(der: &[u8], ids: &[Identity]) -> Result<Vec<u8>> {
    let ci = content_info(der)?;
    if ci.content_type != rfc5911::ID_ENVELOPED_DATA {
        return Err(err("not an encrypted message"));
    }
    let ed: EnvelopedData = ci.content.decode_as().map_err(err)?;
    let mut cek = None;
    'outer: for ri in ed.recip_infos.0.iter() {
        if let RecipientInfo::Kari(ka) = ri {
            for id in ids {
                let PrivKey::Ec(secret) = &id.key else { continue };
                let mine = issuer_serial(&id.cert);
                for rek in ka.recipient_enc_keys.iter().filter(|r| ec::kari_is_for(&r.rid, &mine)) {
                    if let Some(key) = ec::unwrap_cek(ka, rek.enc_key.as_bytes(), secret) {
                        cek = Some(key);
                        break 'outer;
                    }
                }
            }
            continue;
        }
        let RecipientInfo::Ktri(k) = ri else { continue };
        for id in ids {
            let PrivKey::Rsa(rsa_key) = &id.key else { continue };
            let mine = match &k.rid {
                RecipientIdentifier::IssuerAndSerialNumber(is) => *is == issuer_serial(&id.cert),
                RecipientIdentifier::SubjectKeyIdentifier(_) => true,
            };
            if !mine {
                continue;
            }
            let enc = k.enc_key.as_bytes();
            let key = if k.key_enc_alg.oid == rfc5912::ID_RSAES_OAEP {
                rsa_key.decrypt(rsa::Oaep::<sha1::Sha1>::new(), enc).or_else(|_| rsa_key.decrypt(rsa::Oaep::<Sha256>::new(), enc))
            } else {
                rsa_key.decrypt(Pkcs1v15Encrypt, enc)
            };
            if let Ok(key) = key {
                cek = Some(key);
                break 'outer;
            }
        }
    }
    let cek = cek.ok_or_else(|| err("this message wasn't encrypted to any of your certificates"))?;
    let eci = &ed.encrypted_content;
    let iv: OctetString = eci.content_enc_alg.parameters.as_ref().ok_or_else(|| err("missing IV"))?.decode_as().map_err(err)?;
    let ct = eci.encrypted_content.as_ref().ok_or_else(|| err("no content"))?.as_bytes();
    use cbc::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyIvInit};
    let iv = iv.as_bytes();
    let oid = eci.content_enc_alg.oid;
    let out = if oid == rfc5911::ID_AES_256_CBC {
        cbc::Decryptor::<aes::Aes256>::new_from_slices(&cek, iv).map_err(err)?.decrypt_padded_vec::<Pkcs7>(ct)
    } else if oid == rfc5911::ID_AES_192_CBC {
        cbc::Decryptor::<aes::Aes192>::new_from_slices(&cek, iv).map_err(err)?.decrypt_padded_vec::<Pkcs7>(ct)
    } else if oid == rfc5911::ID_AES_128_CBC {
        cbc::Decryptor::<aes::Aes128>::new_from_slices(&cek, iv).map_err(err)?.decrypt_padded_vec::<Pkcs7>(ct)
    } else if oid == DES_EDE3_CBC {
        cbc::Decryptor::<des::TdesEde3>::new_from_slices(&cek, iv).map_err(err)?.decrypt_padded_vec::<Pkcs7>(ct)
    } else {
        return Err(err(format!("unsupported cipher {oid}")));
    };
    out.map_err(|_| err("decryption failed"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct SigResult {
    pub valid: bool,
    /// Signer certificate (DER), when found in the message.
    pub signer: Option<Vec<u8>>,
    /// The signer's certificate chains to a root the operating system trusts.
    pub trusted_chain: bool,
    /// All certificates in the message (signer + intermediates), DER.
    pub certs: Vec<Vec<u8>>,
    /// Opaque-signed messages carry the content inside.
    pub content: Option<Vec<u8>>,
    /// Signing time from the signed attributes.
    pub signed_at: Option<i64>,
}

/// Digest named by a hash or signature algorithm OID (RSA or ECDSA), with the matching PKCS#1 scheme.
fn hash(oid: ObjectIdentifier, data: &[u8]) -> Option<(Vec<u8>, Pkcs1v15Sign)> {
    Some(if oid == rfc5912::ID_SHA_256 || oid == rfc5912::SHA_256_WITH_RSA_ENCRYPTION || oid == ec::ECDSA_SHA256 {
        (Sha256::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha256>())
    } else if oid == rfc5912::ID_SHA_384 || oid == rfc5912::SHA_384_WITH_RSA_ENCRYPTION || oid == ec::ECDSA_SHA384 {
        (Sha384::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha384>())
    } else if oid == rfc5912::ID_SHA_512 || oid == rfc5912::SHA_512_WITH_RSA_ENCRYPTION || oid == ec::ECDSA_SHA512 {
        (Sha512::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha512>())
    } else if oid == rfc5912::ID_SHA_1 || oid == rfc5912::SHA_1_WITH_RSA_ENCRYPTION || oid == ec::ECDSA_SHA1 {
        (sha1::Sha1::digest(data).to_vec(), Pkcs1v15Sign::new::<sha1::Sha1>())
    } else {
        return None;
    })
}

/// Check `sig` over `data` with the key in `signer`'s certificate (RSA or ECDSA). The hash comes
/// from the signature algorithm when it names one (sha256WithRSA, ecdsa-with-SHA384...), else from
/// `digest_alg` (CMS SignerInfo with plain rsaEncryption).
pub fn verify_by(signer: &Certificate, sig_alg: ObjectIdentifier, digest_alg: Option<ObjectIdentifier>, data: &[u8], sig: &[u8]) -> bool {
    let named = hash(sig_alg, &[]).is_some();
    let Some(hash_oid) = (if named { Some(sig_alg) } else { digest_alg }) else { return false };
    let Some((digest, scheme)) = hash(hash_oid, data) else { return false };
    let spki = &signer.tbs_certificate().subject_public_key_info();
    if spki.algorithm.oid == ec::ID_EC_PUBLIC_KEY {
        ec::verify_prehash(spki, &digest, sig)
    } else {
        rsa_public(signer).map(|pk| pk.verify(scheme, &digest, sig).is_ok()).unwrap_or(false)
    }
}

/// Verify a detached signature over `content`, or an opaque signed-data message (`content` None).
pub fn verify(sig_der: &[u8], content: Option<&[u8]>, extra_roots: &[Certificate]) -> Result<SigResult> {
    let ci = content_info(sig_der)?;
    if ci.content_type != rfc5911::ID_SIGNED_DATA {
        return Err(err("not a signature"));
    }
    let sd: SignedData = ci.content.decode_as().map_err(err)?;
    let certs: Vec<Certificate> = sd
        .certificates
        .as_ref()
        .map(|cs| cs.0.iter().filter_map(|c| if let CertificateChoices::Certificate(c) = c { Some(c.clone()) } else { None }).collect())
        .unwrap_or_default();
    let econtent = sd
        .encap_content_info
        .econtent
        .as_ref()
        .and_then(|a| a.decode_as::<OctetString>().ok())
        .map(|o| o.into_bytes().into_vec());
    let data: Vec<u8> = match (content, &econtent) {
        (Some(c), _) => c.to_vec(),
        (None, Some(e)) => e.clone(),
        (None, None) => return Err(err("signature without content")),
    };
    let mut out = SigResult {
        valid: false,
        signer: None,
        trusted_chain: false,
        certs: certs.iter().map(cert_der).collect(),
        content: econtent.clone(),
        signed_at: None,
    };
    let Some(si) = sd.signer_infos.0.iter().next() else { return Ok(out) };
    let signer = certs.iter().find(|c| match &si.sid {
        SignerIdentifier::IssuerAndSerialNumber(is) => *is == issuer_serial(c),
        SignerIdentifier::SubjectKeyIdentifier(ski) => c
            .tbs_certificate()
            .extensions()
            .into_iter()
            .flatten()
            .any(|e| e.extn_id == const_oid::db::rfc5280::ID_CE_SUBJECT_KEY_IDENTIFIER && e.extn_value.as_bytes().ends_with(ski.0.as_bytes())),
    });
    let Some(signer) = signer else { return Ok(out) };
    out.signer = Some(cert_der(signer));
    let Some((digest, _)) = hash(si.digest_alg.oid, &data) else { return Ok(out) };
    let signed_bytes = match &si.signed_attrs {
        Some(attrs) => {
            let md = attrs
                .iter()
                .find(|a| a.oid == rfc5911::ID_MESSAGE_DIGEST)
                .and_then(|a| a.values.iter().next())
                .and_then(|v| v.decode_as::<OctetString>().ok());
            if md.map(|m| m.as_bytes() != digest.as_slice()).unwrap_or(true) {
                return Ok(out);
            }
            out.signed_at = attrs
                .iter()
                .find(|a| a.oid == rfc5911::ID_SIGNING_TIME)
                .and_then(|a| a.values.iter().next())
                .and_then(|v| v.to_der().ok().and_then(|d| x509_cert::time::Time::from_der(&d).ok()))
                .map(|t| t.to_unix_duration().as_secs() as i64);
            attrs.to_der().map_err(err)?
        }
        None => data.clone(),
    };
    out.valid = verify_by(signer, si.signature_algorithm.oid, Some(si.digest_alg.oid), &signed_bytes, si.signature.as_bytes());
    out.trusted_chain = out.valid && chains_to_root(signer, &certs, extra_roots);
    Ok(out)
}

pub fn signed_by(child: &Certificate, issuer: &Certificate) -> bool {
    if child.tbs_certificate().issuer() != issuer.tbs_certificate().subject() {
        return false;
    }
    let (Ok(tbs), Some(sig)) = (child.tbs_certificate().to_der(), child.signature().as_bytes()) else { return false };
    verify_by(issuer, child.signature_algorithm().oid, None, &tbs, sig)
}

pub fn os_roots() -> &'static Vec<Certificate> {
    static ROOTS: OnceLock<Vec<Certificate>> = OnceLock::new();
    ROOTS.get_or_init(|| rustls_native_certs::load_native_certs().certs.iter().filter_map(|c| Certificate::from_der(c.as_ref()).ok()).collect())
}

/// Leaf → intermediates (from the message) → a root the OS trusts (or one the user added).
pub fn chains_to_root(leaf: &Certificate, pool: &[Certificate], extra_roots: &[Certificate]) -> bool {
    let now = chrono::Utc::now().timestamp() as u64;
    let valid_now = |c: &Certificate| {
        let v = &c.tbs_certificate().validity();
        v.not_before.to_unix_duration().as_secs() <= now && now <= v.not_after.to_unix_duration().as_secs()
    };
    let mut current = leaf.clone();
    for _ in 0..8 {
        if !valid_now(&current) {
            return false;
        }
        if extra_roots.iter().chain(os_roots().iter()).any(|r| *r == current || signed_by(&current, r)) {
            return true;
        }
        match pool.iter().find(|c| **c != current && signed_by(&current, c)) {
            Some(next) => current = next.clone(),
            None => return false,
        }
    }
    false
}

/// BER → DER for CMS: definite lengths, chunked OCTET STRINGs joined (also the implicit
/// [0] encryptedContent of EncryptedContentInfo), SET OF elements sorted.
pub fn ber_to_der(input: &[u8]) -> Option<Vec<u8>> {
    struct Tlv {
        tag: Vec<u8>,
        constructed: bool,
        children: Vec<Tlv>,
        value: Vec<u8>,
    }
    fn parse(b: &[u8], pos: &mut usize, depth: usize) -> Option<Tlv> {
        if depth > 64 {
            return None;
        }
        let start = *pos;
        let first = *b.get(*pos)?;
        *pos += 1;
        if first & 0x1f == 0x1f {
            while b.get(*pos)? & 0x80 != 0 {
                *pos += 1;
            }
            *pos += 1;
        }
        let tag = b[start..*pos].to_vec();
        let constructed = first & 0x20 != 0;
        let l = *b.get(*pos)?;
        *pos += 1;
        let len: Option<usize> = if l == 0x80 {
            None
        } else if l & 0x80 != 0 {
            let n = (l & 0x7f) as usize;
            if n > 4 {
                return None;
            }
            let mut v = 0usize;
            for _ in 0..n {
                v = (v << 8) | *b.get(*pos)? as usize;
                *pos += 1;
            }
            Some(v)
        } else {
            Some(l as usize)
        };
        if !constructed {
            let len = len?;
            let value = b.get(*pos..*pos + len)?.to_vec();
            *pos += len;
            return Some(Tlv { tag, constructed, children: vec![], value });
        }
        let mut children = vec![];
        match len {
            Some(len) => {
                let end = *pos + len;
                if end > b.len() {
                    return None;
                }
                while *pos < end {
                    children.push(parse(b, pos, depth + 1)?);
                }
            }
            None => loop {
                if b.get(*pos..*pos + 2)? == [0, 0] {
                    *pos += 2;
                    break;
                }
                children.push(parse(b, pos, depth + 1)?);
            },
        }
        Some(Tlv { tag, constructed, children, value: vec![] })
    }
    fn flatten_octets(t: &Tlv) -> Vec<u8> {
        if t.constructed {
            t.children.iter().flat_map(flatten_octets).collect()
        } else {
            t.value.clone()
        }
    }
    fn len_bytes(n: usize) -> Vec<u8> {
        if n < 0x80 {
            vec![n as u8]
        } else {
            let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
            let mut v = vec![0x80 | bytes.len() as u8];
            v.extend(bytes);
            v
        }
    }
    fn emit(t: &Tlv, implicit_octets: bool) -> Vec<u8> {
        let mut out = vec![];
        // Universal OCTET STRING (0x24 constructed) and the implicit [0] encryptedContent become primitive.
        if t.constructed && (t.tag == [0x24] || (implicit_octets && t.tag == [0xA0])) {
            let mut tag = t.tag.clone();
            tag[0] &= !0x20;
            let v = flatten_octets(t);
            out.extend(tag);
            out.extend(len_bytes(v.len()));
            out.extend(v);
            return out;
        }
        if !t.constructed {
            out.extend(&t.tag);
            out.extend(len_bytes(t.value.len()));
            out.extend(&t.value);
            return out;
        }
        // EncryptedContentInfo ::= SEQUENCE { OID, AlgorithmIdentifier, [0] IMPLICIT OCTET STRING }
        let eci = t.tag == [0x30] && t.children.len() == 3 && t.children[0].tag == [0x06] && t.children[1].tag == [0x30];
        let mut parts: Vec<Vec<u8>> = t.children.iter().enumerate().map(|(i, c)| emit(c, eci && i == 2)).collect();
        if t.tag == [0x31] {
            parts.sort();
        }
        let body: Vec<u8> = parts.concat();
        out.extend(&t.tag);
        out.extend(len_bytes(body.len()));
        out.extend(body);
        out
    }
    let mut pos = 0;
    let t = parse(input, &mut pos, 0)?;
    Some(emit(&t, false))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use x509_cert::builder::profile::BuilderProfile;
    use x509_cert::builder::{Builder, CertificateBuilder};
    use x509_cert::ext::{Extension, ToExtension};
    use x509_cert::name::Name;
    use x509_cert::serial_number::SerialNumber;
    use x509_cert::time::Validity;

    /// Plain test certificates: a self-signed (or `issuer`-signed) certificate, CA or end entity.
    pub struct TestProfile {
        pub subject: Name,
        pub issuer: Option<Name>,
        pub ca: bool,
    }

    impl BuilderProfile for TestProfile {
        fn get_issuer(&self, subject: &Name) -> Name {
            self.issuer.clone().unwrap_or_else(|| subject.clone())
        }
        fn get_subject(&self) -> Name {
            self.subject.clone()
        }
        fn build_extensions(
            &self,
            _spk: spki::SubjectPublicKeyInfoRef<'_>,
            _issuer_spk: spki::SubjectPublicKeyInfoRef<'_>,
            tbs: &x509_cert::TbsCertificate,
        ) -> x509_cert::builder::Result<Vec<Extension>> {
            if !self.ca {
                return Ok(vec![]);
            }
            let bc = x509_cert::ext::pkix::BasicConstraints { ca: true, path_len_constraint: None };
            Ok(vec![bc.to_extension(tbs.subject(), &[]).map_err(x509_cert::builder::Error::Asn1)?])
        }
    }

    pub fn profile(subject: &str, issuer: Option<Name>, ca: bool) -> TestProfile {
        TestProfile { subject: subject.parse().unwrap(), issuer, ca }
    }

    /// Self-signed test identity for `email`.
    pub fn identity(email: &str) -> Identity {
        let key = RsaPrivateKey::new(&mut rand10::rng(), 2048).unwrap();
        let signer = rsa::pkcs1v15::SigningKey::<Sha256>::new(key.clone());
        let spki = spki::SubjectPublicKeyInfoOwned::from_key(&key.to_public_key()).unwrap();
        let mut b = CertificateBuilder::new(
            profile(&format!("CN=Test {email}"), None, true),
            SerialNumber::from(7u32),
            Validity::from_now(std::time::Duration::from_secs(3600)).unwrap(),
            spki,
        )
        .unwrap();
        let san = x509_cert::ext::pkix::SubjectAltName(vec![x509_cert::ext::pkix::name::GeneralName::Rfc822Name(
            der::asn1::Ia5String::new(email).unwrap(),
        )]);
        b.add_extension(&san).unwrap();
        let cert = b.build::<_, rsa::pkcs1v15::Signature>(&signer).unwrap();
        Identity { key: PrivKey::Rsa(key), cert, chain: vec![] }
    }

    #[test]
    fn sign_encrypt_decrypt_verify() {
        let ana = identity("ana@firma.ro");
        let bob = identity("bogdan@firma.ro");
        let i = info(&ana.cert);
        assert_eq!(i.emails, vec!["ana@firma.ro".to_string()]);
        assert_eq!(i.subject, "Test ana@firma.ro");

        let body = b"Content-Type: text/plain\r\n\r\nBuna ziua\r\n";
        let sig = sign_detached(&ana, body).unwrap();
        let r = verify(&sig, Some(body), &[]).unwrap();
        assert!(r.valid);
        assert_eq!(r.signer, Some(cert_der(&ana.cert)));
        assert!(!r.trusted_chain, "a self-signed test certificate isn't trusted by the OS");
        assert!(verify(&sig, Some(body), &[ana.cert.clone()]).unwrap().trusted_chain, "trusted once the user adds it");
        assert!(!verify(&sig, Some(b"tampered"), &[]).unwrap().valid);

        let enc = encrypt(&[bob.cert.clone(), ana.cert.clone()], body).unwrap();
        assert!(is_enveloped(&enc));
        assert_eq!(decrypt(&enc, &[bob.clone()]).unwrap(), body);
        assert_eq!(decrypt(&enc, &[ana.clone()]).unwrap(), body);
        assert!(decrypt(&enc, &[identity("eve@x.ro")]).is_err());
    }

    #[test]
    fn ber_indefinite_lengths_are_normalised() {
        // SEQUENCE (indefinite) { OCTET STRING constructed (indefinite) { "ab", "c" } }
        let ber = [0x30, 0x80, 0x24, 0x80, 0x04, 0x02, b'a', b'b', 0x04, 0x01, b'c', 0x00, 0x00, 0x00, 0x00];
        assert_eq!(ber_to_der(&ber).unwrap(), vec![0x30, 0x05, 0x04, 0x03, b'a', b'b', b'c']);
        // DER passes through unchanged.
        let der = [0x30, 0x03, 0x02, 0x01, 0x05];
        assert_eq!(ber_to_der(&der).unwrap(), der.to_vec());
    }

    /// Self-signed EC test identity (P-256 or P-384).
    pub fn ec_identity(email: &str, p384: bool) -> Identity {
        let subject = format!("CN=EC {email}");
        let validity = Validity::from_now(std::time::Duration::from_secs(3600)).unwrap();
        let san = x509_cert::ext::pkix::SubjectAltName(vec![x509_cert::ext::pkix::name::GeneralName::Rfc822Name(
            der::asn1::Ia5String::new(email).unwrap(),
        )]);
        if p384 {
            let key = p384::SecretKey::random(&mut rand10::rng());
            let signer = p384::ecdsa::SigningKey::from(key.clone());
            let spki = spki::SubjectPublicKeyInfoOwned::from_key(&key.public_key()).unwrap();
            let mut b = CertificateBuilder::new(profile(&subject, None, true), SerialNumber::from(9u32), validity, spki).unwrap();
            b.add_extension(&san).unwrap();
            let cert = b.build::<_, p384::ecdsa::DerSignature>(&signer).unwrap();
            Identity { key: PrivKey::Ec(EcSecret::P384(key)), cert, chain: vec![] }
        } else {
            let key = p256::SecretKey::random(&mut rand10::rng());
            let signer = p256::ecdsa::SigningKey::from(key.clone());
            let spki = spki::SubjectPublicKeyInfoOwned::from_key(&key.public_key()).unwrap();
            let mut b = CertificateBuilder::new(profile(&subject, None, true), SerialNumber::from(8u32), validity, spki).unwrap();
            b.add_extension(&san).unwrap();
            let cert = b.build::<_, p256::ecdsa::DerSignature>(&signer).unwrap();
            Identity { key: PrivKey::Ec(EcSecret::P256(key)), cert, chain: vec![] }
        }
    }

    #[test]
    fn ecdsa_and_ecdh_round_trip() {
        let body = b"Content-Type: text/plain\r\n\r\nBuna ziua, EC\r\n";
        let rsa = identity("rsa@firma.ro");
        for p384 in [false, true] {
            let ana = ec_identity("ana@firma.ro", p384);
            let sig = sign_detached(&ana, body).unwrap();
            let r = verify(&sig, Some(body), &[ana.cert.clone()]).unwrap();
            assert!(r.valid && r.trusted_chain, "ECDSA signature verifies (p384={p384})");
            assert!(!verify(&sig, Some(b"tampered"), &[]).unwrap().valid);
            // A mixed message: one EC recipient (ECDH) and one RSA recipient (key transport).
            let enc = encrypt(&[ana.cert.clone(), rsa.cert.clone()], body).unwrap();
            assert_eq!(decrypt(&enc, &[ana.clone()]).unwrap(), body);
            assert_eq!(decrypt(&enc, &[rsa.clone()]).unwrap(), body);
            assert!(decrypt(&enc, &[ec_identity("eve@x.ro", p384)]).is_err());
        }
    }

    /// EC interop with OpenSSL; files from tests/interop-ec.sh: CLEAR_EC_INTEROP=<dir> cargo test ec_interop -- --ignored
    #[test]
    #[ignore]
    fn ec_interop_with_openssl() {
        let dir = std::path::PathBuf::from(std::env::var("CLEAR_EC_INTEROP").expect("CLEAR_EC_INTEROP"));
        let read = |n: &str| std::fs::read(dir.join(n)).unwrap();
        for curve in ["p256", "p384"] {
            let me = load_p12(&read(&format!("rk-{curve}.p12")), "parola").unwrap();
            let ext = parse_cert(&pem_to_der(&read(&format!("ext-{curve}.crt")))).unwrap();
            // Theirs → Clear Mail: decrypt, then verify the signature inside.
            let signed = decrypt(&read(&format!("in-{curve}.der")), &[me.clone()]).unwrap();
            let r = verify(&signed, None, &[ext.clone()]).unwrap();
            assert!(r.valid && r.trusted_chain, "OpenSSL ECDSA signature ({curve})");
            assert!(String::from_utf8_lossy(r.content.as_deref().unwrap()).contains("Salut EC"));
            // Clear Mail → theirs: sign (opaque via detached + content) and encrypt to their EC cert.
            let content = format!("Contractul EC {curve}").into_bytes();
            std::fs::write(dir.join(format!("out-{curve}.sig")), sign_detached(&me, &content).unwrap()).unwrap();
            std::fs::write(dir.join(format!("out-{curve}.txt")), &content).unwrap();
            std::fs::write(dir.join(format!("out-{curve}.der")), encrypt(&[ext], &content).unwrap()).unwrap();
        }
    }

    fn pem_to_der(pem: &[u8]) -> Vec<u8> {
        use base64::Engine;
        let t = String::from_utf8_lossy(pem);
        let b: String = t.lines().filter(|l| !l.starts_with("-----")).collect();
        base64::engine::general_purpose::STANDARD.decode(b.trim()).unwrap()
    }
}
