//! Elliptic-curve S/MIME (P-256, P-384): ECDSA signatures and ECDH key agreement for enveloped
//! data (RFC 5753: dhSinglePass-stdDH-sha*kdf-scheme, ANSI X9.63 KDF, AES key wrap RFC 3394).
//! Pure functions; used by `smime`.
use cms::cert::IssuerAndSerialNumber;
use cms::content_info::CmsVersion;
use cms::enveloped_data::{
    KeyAgreeRecipientIdentifier, KeyAgreeRecipientInfo, OriginatorIdentifierOrKey, OriginatorPublicKey, RecipientEncryptedKey, RecipientInfo,
};
use const_oid::ObjectIdentifier;
use der::asn1::{BitString, OctetString};
use der::{Any, Encode, Sequence};
use sha2::{Digest, Sha256, Sha384, Sha512};
use spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned};
use x509_cert::Certificate;

pub const ID_EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
pub const SECP256R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
pub const SECP384R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");
pub const ECDSA_SHA1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.1");
pub const ECDSA_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
pub const ECDSA_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.3");
pub const ECDSA_SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.4");
const DH_SHA1_KDF: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.133.16.840.63.0.2");
const DH_SHA256_KDF: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.1");
const DH_SHA384_KDF: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.2");
const DH_SHA512_KDF: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.3");
const AES128_WRAP: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.5");
const AES192_WRAP: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.25");
const AES256_WRAP: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.45");

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    P256,
    P384,
}

/// An EC private key from a .p12/.pfx.
#[derive(Clone)]
pub enum EcSecret {
    P256(p256::SecretKey),
    P384(p384::SecretKey),
}

impl EcSecret {
    pub fn from_pkcs8(der: &[u8]) -> Option<Self> {
        use p256::pkcs8::DecodePrivateKey;
        p256::SecretKey::from_pkcs8_der(der).map(EcSecret::P256).ok().or_else(|| p384::SecretKey::from_pkcs8_der(der).map(EcSecret::P384).ok())
    }

    pub fn curve(&self) -> Curve {
        match self {
            EcSecret::P256(_) => Curve::P256,
            EcSecret::P384(_) => Curve::P384,
        }
    }

    /// Uncompressed public point (matches a certificate's subjectPublicKey).
    pub fn public_point(&self) -> Vec<u8> {
        use p256::elliptic_curve::sec1::ToSec1Point;
        match self {
            EcSecret::P256(k) => k.public_key().to_sec1_point(false).as_bytes().to_vec(),
            EcSecret::P384(k) => k.public_key().to_sec1_point(false).as_bytes().to_vec(),
        }
    }

    fn agree(&self, peer_point: &[u8]) -> Option<Vec<u8>> {
        match self {
            EcSecret::P256(k) => {
                let peer = p256::PublicKey::from_sec1_bytes(peer_point).ok()?;
                Some(p256::ecdh::diffie_hellman(k.to_nonzero_scalar(), peer.as_affine()).raw_secret_bytes().to_vec())
            }
            EcSecret::P384(k) => {
                let peer = p384::PublicKey::from_sec1_bytes(peer_point).ok()?;
                Some(p384::ecdh::diffie_hellman(k.to_nonzero_scalar(), peer.as_affine()).raw_secret_bytes().to_vec())
            }
        }
    }

    pub fn to_pkcs8_der(&self) -> Option<Vec<u8>> {
        use p256::pkcs8::EncodePrivateKey;
        match self {
            EcSecret::P256(k) => k.to_pkcs8_der().ok().map(|d| d.as_bytes().to_vec()),
            EcSecret::P384(k) => k.to_pkcs8_der().ok().map(|d| d.as_bytes().to_vec()),
        }
    }
}

pub fn curve_of(spki: &SubjectPublicKeyInfoOwned) -> Option<Curve> {
    if spki.algorithm.oid != ID_EC_PUBLIC_KEY {
        return None;
    }
    let named: ObjectIdentifier = spki.algorithm.parameters.as_ref()?.decode_as().ok()?;
    match named {
        n if n == SECP256R1 => Some(Curve::P256),
        n if n == SECP384R1 => Some(Curve::P384),
        _ => None,
    }
}

pub fn is_ec(c: &Certificate) -> bool {
    c.tbs_certificate().subject_public_key_info().algorithm.oid == ID_EC_PUBLIC_KEY
}

/// ECDSA check of a DER signature over an already computed digest.
pub fn verify_prehash(spki: &SubjectPublicKeyInfoOwned, digest: &[u8], sig: &[u8]) -> bool {
    use ecdsa::signature::hazmat::PrehashVerifier;
    let point = spki.subject_public_key.raw_bytes();
    match curve_of(spki) {
        Some(Curve::P256) => {
            let (Ok(vk), Ok(s)) = (p256::ecdsa::VerifyingKey::from_sec1_bytes(point), p256::ecdsa::Signature::from_der(sig)) else { return false };
            vk.verify_prehash(digest, &s).is_ok()
        }
        Some(Curve::P384) => {
            let (Ok(vk), Ok(s)) = (p384::ecdsa::VerifyingKey::from_sec1_bytes(point), p384::ecdsa::Signature::from_der(sig)) else { return false };
            vk.verify_prehash(digest, &s).is_ok()
        }
        None => false,
    }
}

/// ECC-CMS-SharedInfo (RFC 5753 §7.2), the "other info" of the X9.63 KDF.
#[derive(Clone, Debug, Eq, PartialEq, Sequence)]
struct EccCmsSharedInfo {
    key_info: AlgorithmIdentifierOwned,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT", optional = "true")]
    entity_u_info: Option<OctetString>,
    #[asn1(context_specific = "2", tag_mode = "EXPLICIT")]
    supp_pub_info: OctetString,
}

fn wrap_len(oid: ObjectIdentifier) -> Option<usize> {
    match oid {
        o if o == AES128_WRAP => Some(16),
        o if o == AES192_WRAP => Some(24),
        o if o == AES256_WRAP => Some(32),
        _ => None,
    }
}

/// ANSI X9.63 KDF: Hash(Z || counter || SharedInfo) until `len` bytes.
fn x963_kdf(kdf: ObjectIdentifier, z: &[u8], shared_info: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut out = vec![];
    let mut counter: u32 = 1;
    while out.len() < len {
        let mut input = z.to_vec();
        input.extend_from_slice(&counter.to_be_bytes());
        input.extend_from_slice(shared_info);
        let block = match kdf {
            o if o == DH_SHA1_KDF => sha1::Sha1::digest(&input).to_vec(),
            o if o == DH_SHA256_KDF => Sha256::digest(&input).to_vec(),
            o if o == DH_SHA384_KDF => Sha384::digest(&input).to_vec(),
            o if o == DH_SHA512_KDF => Sha512::digest(&input).to_vec(),
            _ => return None,
        };
        out.extend_from_slice(&block);
        counter += 1;
    }
    out.truncate(len);
    Some(out)
}

fn kek(kdf: ObjectIdentifier, wrap: ObjectIdentifier, z: &[u8], ukm: Option<&OctetString>) -> Option<Vec<u8>> {
    let len = wrap_len(wrap)?;
    let info = EccCmsSharedInfo {
        key_info: AlgorithmIdentifierOwned { oid: wrap, parameters: None },
        entity_u_info: ukm.cloned(),
        supp_pub_info: OctetString::new(((len * 8) as u32).to_be_bytes().to_vec()).ok()?,
    };
    x963_kdf(kdf, z, &info.to_der().ok()?, len)
}

fn aes_wrap(kek: &[u8], data: &[u8], unwrap: bool) -> Option<Vec<u8>> {
    macro_rules! run {
        ($t:ty) => {{
            use aes::cipher::KeyInit;
            let k = aes_kw::AesKw::<$t>::new_from_slice(kek).ok()?;
            if unwrap {
                let mut buf = vec![0u8; data.len().checked_sub(8)?];
                k.unwrap_key(data, &mut buf).ok().map(|o| o.to_vec())
            } else {
                let mut buf = vec![0u8; data.len() + 8];
                k.wrap_key(data, &mut buf).ok().map(|o| o.to_vec())
            }
        }};
    }
    match kek.len() {
        16 => run!(aes::Aes128),
        24 => run!(aes::Aes192),
        32 => run!(aes::Aes256),
        _ => None,
    }
}

/// Content-encryption key from a KeyAgreeRecipientInfo addressed to `secret`.
pub fn unwrap_cek(kari: &KeyAgreeRecipientInfo, enc_key: &[u8], secret: &EcSecret) -> Option<Vec<u8>> {
    let OriginatorIdentifierOrKey::OriginatorKey(OriginatorPublicKey { public_key, .. }) = &kari.originator else { return None };
    let z = secret.agree(public_key.raw_bytes())?;
    let wrap: AlgorithmIdentifierOwned = kari.key_enc_alg.parameters.as_ref()?.decode_as().ok()?;
    let k = kek(kari.key_enc_alg.oid, wrap.oid, &z, kari.ukm.as_ref())?;
    aes_wrap(&k, enc_key, true)
}

/// Is this KeyAgreeRecipientInfo entry for the certificate `mine`?
pub fn kari_is_for(rid: &KeyAgreeRecipientIdentifier, mine: &IssuerAndSerialNumber) -> bool {
    match rid {
        KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(is) => is == mine,
        KeyAgreeRecipientIdentifier::RKeyId(_) => true,
    }
}

/// KeyAgreeRecipientInfo for an EC recipient certificate (ephemeral-static ECDH, RFC 5753):
/// P-256 → SHA-256 KDF, P-384 → SHA-384 KDF; CEK wrapped with AES-256 key wrap.
pub fn kari_for(cert: &Certificate, rid: IssuerAndSerialNumber, cek: &[u8]) -> Option<RecipientInfo> {
    use p256::elliptic_curve::sec1::ToSec1Point;
    let spki = &cert.tbs_certificate().subject_public_key_info();
    let peer = spki.subject_public_key.raw_bytes();
    let (z, eph_point, kdf) = match curve_of(spki)? {
        Curve::P256 => {
            let peer = p256::PublicKey::from_sec1_bytes(peer).ok()?;
            let eph = p256::ecdh::EphemeralSecret::random(&mut rand10::rng());
            let z = eph.diffie_hellman(&peer).raw_secret_bytes().to_vec();
            (z, eph.public_key().to_sec1_point(false).as_bytes().to_vec(), DH_SHA256_KDF)
        }
        Curve::P384 => {
            let peer = p384::PublicKey::from_sec1_bytes(peer).ok()?;
            let eph = p384::ecdh::EphemeralSecret::random(&mut rand10::rng());
            let z = eph.diffie_hellman(&peer).raw_secret_bytes().to_vec();
            (z, eph.public_key().to_sec1_point(false).as_bytes().to_vec(), DH_SHA384_KDF)
        }
    };
    let k = kek(kdf, AES256_WRAP, &z, None)?;
    let wrapped = aes_wrap(&k, cek, false)?;
    Some(RecipientInfo::Kari(KeyAgreeRecipientInfo {
        version: CmsVersion::V3,
        originator: OriginatorIdentifierOrKey::OriginatorKey(OriginatorPublicKey {
            algorithm: AlgorithmIdentifierOwned { oid: ID_EC_PUBLIC_KEY, parameters: None },
            public_key: BitString::from_bytes(&eph_point).ok()?,
        }),
        ukm: None,
        key_enc_alg: AlgorithmIdentifierOwned {
            oid: kdf,
            parameters: Some(Any::encode_from(&AlgorithmIdentifierOwned { oid: AES256_WRAP, parameters: None }).ok()?),
        },
        recipient_enc_keys: vec![RecipientEncryptedKey { rid: KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(rid), enc_key: OctetString::new(wrapped).ok()? }],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x963_kdf_matches_known_vector() {
        // NIST CAVS ANSI X9.63 KDF, SHA-256, |Z| = 192 bits, no SharedInfo, 128-bit output.
        let z = hex::decode("96c05619d56c328ab95fe84b18264b08725b85e33fd34f08").unwrap();
        let out = x963_kdf(DH_SHA256_KDF, &z, &[], 16).unwrap();
        assert_eq!(hex::encode(out), "443024c3dae66b95e6f5670601558f71");
    }

    #[test]
    fn aes_key_wrap_rfc3394_vector() {
        let kek = hex::decode("000102030405060708090A0B0C0D0E0F").unwrap();
        let data = hex::decode("00112233445566778899AABBCCDDEEFF").unwrap();
        let w = aes_wrap(&kek, &data, false).unwrap();
        assert_eq!(hex::encode_upper(&w), "1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5");
        assert_eq!(aes_wrap(&kek, &w, true).unwrap(), data);
    }
}
