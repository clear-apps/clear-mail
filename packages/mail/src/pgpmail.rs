//! OpenPGP for mail (RFC 9580 keys, PGP/MIME RFC 3156) on rPGP. Pure functions, no I/O:
//! key generation and inspection, detached signatures, encrypt (+sign), decrypt (+verify).
use pgp::composed::{
    ArmorOptions, Deserializable, DetachedSignature, EncryptionCaps, KeyType, Message, MessageBuilder, SecretKeyParamsBuilder,
    SignedPublicKey, SignedPublicSubKey, SignedSecretKey, SubkeyParamsBuilder,
};
use pgp::crypto::{ecc_curve::ECCCurve, hash::HashAlgorithm, sym::SymmetricKeyAlgorithm};
use pgp::ser::Serialize as _;
use pgp::types::{KeyDetails, Password, SigningKey};
use rand::{distributions::Alphanumeric, Rng};
use serde::Serialize;

use crate::error::{MailError, Result};

fn err(e: impl std::fmt::Display) -> MailError {
    MailError::Other(format!("OpenPGP: {e}"))
}

pub fn fingerprint(k: &impl KeyDetails) -> String {
    format!("{:X}", k.fingerprint())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PgpKeyInfo {
    pub fingerprint: String,
    pub user_ids: Vec<String>,
    pub emails: Vec<String>,
    pub created: i64,
    pub expires: Option<i64>,
    pub can_encrypt: bool,
    pub revoked: bool,
}

/// "Ana Pop <ana@firma.ro>" → "ana@firma.ro" (lower case).
pub fn email_of(uid: &str) -> Option<String> {
    let s = match (uid.rfind('<'), uid.rfind('>')) {
        (Some(a), Some(b)) if b > a => &uid[a + 1..b],
        _ => uid,
    };
    let s = s.trim();
    s.contains('@').then(|| s.to_lowercase())
}

pub fn info(k: &SignedPublicKey) -> PgpKeyInfo {
    let created = k.primary_key.created_at().as_secs() as i64;
    let user_ids: Vec<String> = k.details.users.iter().filter_map(|u| u.id.as_str().map(str::to_string)).collect();
    let expires = k
        .details
        .users
        .iter()
        .flat_map(|u| u.signatures.iter())
        .filter_map(|s| s.key_expiration_time())
        .filter_map(|d| d.as_secs().map(|x| created + x as i64))
        .max();
    PgpKeyInfo {
        fingerprint: fingerprint(&k.primary_key),
        emails: user_ids.iter().filter_map(|u| email_of(u)).collect(),
        user_ids,
        created,
        expires,
        can_encrypt: !encryption_keys(k).is_empty(),
        revoked: !k.details.revocation_signatures.is_empty(),
    }
}

/// Valid encryption subkeys (flagged for encryption, not expired, not revoked).
pub fn encryption_keys(k: &SignedPublicKey) -> Vec<&SignedPublicSubKey> {
    let now = chrono::Utc::now().timestamp();
    k.public_subkeys
        .iter()
        .filter(|s| {
            let Some(sig) = s.signatures.last() else { return false };
            if sig.typ() == Some(pgp::packet::SignatureType::SubkeyRevocation) {
                return false;
            }
            let flags = sig.key_flags();
            let expired = sig.key_expiration_time().and_then(|d| d.as_secs()).map(|x| s.key.created_at().as_secs() as i64 + x as i64 <= now).unwrap_or(false);
            (flags.encrypt_comms() || flags.encrypt_storage()) && !expired && s.key.algorithm().can_encrypt()
        })
        .collect()
}

fn signing_key(k: &SignedSecretKey) -> &dyn SigningKey {
    k.secret_subkeys
        .iter()
        .find(|s| s.signatures.last().map(|sig| sig.key_flags().sign()).unwrap_or(false))
        .map(|s| &s.key as &dyn SigningKey)
        .unwrap_or(&k.primary_key)
}

/// New key for `name <email>`: Ed25519 primary (certify + sign) and an X25519 encryption subkey,
/// v4 format so GnuPG 2.2+, Thunderbird, Proton and K-9/FairEmail read it.
/// Returns (secret key armored and protected by `passphrase`, public key armored, fingerprint).
pub fn generate(name: &str, email: &str, passphrase: &str) -> Result<(String, String, String)> {
    let uid = if name.trim().is_empty() { format!("<{email}>") } else { format!("{} <{email}>", name.trim()) };
    let mut enc = SubkeyParamsBuilder::default();
    enc.key_type(KeyType::ECDH(ECCCurve::Curve25519Legacy))
        .can_sign(false)
        .can_encrypt(EncryptionCaps::All)
        .can_authenticate(false)
        .passphrase(Some(passphrase.to_string()));
    let mut params = SecretKeyParamsBuilder::default();
    params
        .key_type(KeyType::Ed25519Legacy)
        .can_certify(true)
        .can_sign(true)
        .can_encrypt(EncryptionCaps::None)
        .primary_user_id(uid)
        .passphrase(Some(passphrase.to_string()))
        .subkeys(vec![enc.build().map_err(err)?]);
    let key = params.build().map_err(err)?.generate(&mut rand10::rng()).map_err(err)?;
    let public = key.to_public_key();
    Ok((
        key.to_armored_string(ArmorOptions::default()).map_err(err)?,
        public.to_armored_string(ArmorOptions::default()).map_err(err)?,
        fingerprint(&key.primary_key),
    ))
}

pub fn random_passphrase() -> String {
    rand::thread_rng().sample_iter(&Alphanumeric).take(40).map(char::from).collect()
}

/// Public keys in a file (armored or binary; a keyring may hold several).
pub fn parse_public(data: &[u8]) -> Result<Vec<SignedPublicKey>> {
    let mut out = vec![];
    let text = String::from_utf8_lossy(data);
    if text.contains("-----BEGIN PGP PUBLIC KEY BLOCK-----") {
        let (keys, _) = SignedPublicKey::from_armor_many(data).map_err(err)?;
        for k in keys {
            out.push(k.map_err(err)?);
        }
    } else if text.contains("-----BEGIN PGP PRIVATE KEY BLOCK-----") {
        out.push(parse_secret(data)?.to_public_key());
    } else {
        for k in SignedPublicKey::from_bytes_many(data).map_err(err)? {
            out.push(k.map_err(err)?);
        }
    }
    for k in &out {
        k.verify_bindings().map_err(err)?;
    }
    if out.is_empty() {
        return Err(err("no key found in the file"));
    }
    Ok(out)
}

pub fn parse_secret(data: &[u8]) -> Result<SignedSecretKey> {
    let (k, _) = SignedSecretKey::from_reader_single(data).map_err(err)?;
    k.verify_bindings().map_err(err)?;
    Ok(k)
}

/// Check that `passphrase` unlocks the secret key (by signing a test string).
pub fn check_passphrase(k: &SignedSecretKey, passphrase: &str) -> Result<()> {
    DetachedSignature::sign_binary_data(&mut rand10::rng(), &k.primary_key, &Password::from(passphrase), HashAlgorithm::Sha256, &b"clear"[..])
        .map(|_| ())
        .map_err(|_| err("wrong passphrase for this key"))
}

pub fn armored_public(k: &SignedPublicKey) -> Result<String> {
    k.to_armored_string(ArmorOptions::default()).map_err(err)
}

pub fn binary_public(k: &SignedPublicKey) -> Result<Vec<u8>> {
    k.to_bytes().map_err(err)
}

/// Detached signature over `data` (the canonical CRLF MIME entity), ASCII armored.
pub fn sign_detached(k: &SignedSecretKey, passphrase: &str, data: &[u8]) -> Result<String> {
    let sig = DetachedSignature::sign_binary_data(&mut rand10::rng(), &Box::new(signing_key(k)), &Password::from(passphrase), HashAlgorithm::Sha256, data)
        .map_err(err)?;
    sig.to_armored_string(ArmorOptions::default()).map_err(err)
}

/// Encrypt `data` to every recipient (each must have an encryption key), optionally signed inside.
pub fn encrypt(recipients: &[SignedPublicKey], signer: Option<(&SignedSecretKey, &str)>, data: Vec<u8>) -> Result<String> {
    let mut b = MessageBuilder::from_bytes("", data).seipd_v1(&mut rand10::rng(), SymmetricKeyAlgorithm::AES256);
    for r in recipients {
        let keys = encryption_keys(r);
        if keys.is_empty() {
            return Err(err(format!("key {} can't encrypt", fingerprint(&r.primary_key))));
        }
        for k in keys {
            b.encrypt_to_key(&mut rand10::rng(), k).map_err(err)?;
        }
    }
    if let Some((k, pw)) = signer {
        b.sign(signing_key(k), Password::from(pw), HashAlgorithm::Sha256);
    }
    b.to_armored_string(&mut rand10::rng(), ArmorOptions::default()).map_err(err)
}

#[derive(Debug, Clone, PartialEq)]
pub enum SigCheck {
    None,
    /// Valid, made by this primary key fingerprint.
    Valid(String),
    Invalid,
    /// Signed, but by a key we don't have (issuer fingerprints / key ids, hex).
    UnknownKey(Vec<String>),
}

fn verify_with(
    senders: &[SignedPublicKey],
    primary: impl Fn(&pgp::packet::PublicKey) -> bool,
    sub: impl Fn(&pgp::packet::PublicSubkey) -> bool,
) -> Option<String> {
    for k in senders {
        if primary(&k.primary_key) || k.public_subkeys.iter().any(|s| sub(&s.key)) {
            return Some(fingerprint(&k.primary_key));
        }
    }
    None
}

pub fn verify_detached(signature: &[u8], data: &[u8], senders: &[SignedPublicKey]) -> SigCheck {
    let Ok((sig, _)) = DetachedSignature::from_reader_single(signature) else { return SigCheck::Invalid };
    if let Some(fp) = verify_with(senders, |k| sig.signature.verify(k, data).is_ok(), |k| sig.signature.verify(k, data).is_ok()) {
        return SigCheck::Valid(fp);
    }
    let issuers: Vec<String> = sig
        .signature
        .issuer_fingerprint()
        .iter()
        .map(|f| format!("{f:X}"))
        .chain(sig.signature.issuer_key_id().iter().map(|k| k.as_ref().iter().map(|b| format!("{b:02X}")).collect::<String>()))
        .collect();
    let ours = senders.iter().any(|k| {
        let fps: Vec<String> = std::iter::once(fingerprint(&k.primary_key)).chain(k.public_subkeys.iter().map(|s| fingerprint(&s.key))).collect();
        issuers.iter().any(|i| fps.iter().any(|f| f.ends_with(i.as_str())))
    });
    if ours {
        SigCheck::Invalid
    } else {
        SigCheck::UnknownKey(issuers)
    }
}

pub struct Decrypted {
    pub data: Vec<u8>,
    pub signature: SigCheck,
}

/// Decrypt with any of our secret keys; check an inner signature against `senders`.
pub fn decrypt(message: &[u8], keys: &[(SignedSecretKey, String)], senders: &[SignedPublicKey]) -> Result<Decrypted> {
    let armored = String::from_utf8_lossy(message).contains("-----BEGIN PGP MESSAGE-----");
    let msg = if armored { Message::from_armor(message).map_err(err)?.0 } else { Message::from_bytes(message).map_err(err)? };
    let pws: Vec<Password> = keys.iter().map(|(_, p)| Password::from(p.as_str())).collect();
    let mut m = msg
        .decrypt_with_keys(pws.iter().collect(), keys.iter().map(|(k, _)| k).collect())
        .map_err(|_| err("none of your keys can open this message"))?;
    if m.is_compressed() {
        m = m.decompress().map_err(err)?;
    }
    let data = m.as_data_vec().map_err(err)?;
    let signature = if m.is_signed() {
        match verify_with(senders, |k| m.verify(k).is_ok(), |k| m.verify(k).is_ok()) {
            Some(fp) => SigCheck::Valid(fp),
            None => SigCheck::UnknownKey(vec![]),
        }
    } else {
        SigCheck::None
    };
    Ok(Decrypted { data, signature })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_sign_encrypt_decrypt_roundtrip() {
        let (sec_a, pub_a, fp_a) = generate("Ana Pop", "ana@firma.ro", "pw-a").unwrap();
        let (sec_b, pub_b, _) = generate("", "bogdan@firma.ro", "pw-b").unwrap();
        let ka = parse_secret(sec_a.as_bytes()).unwrap();
        let kb = parse_secret(sec_b.as_bytes()).unwrap();
        let pa = parse_public(pub_a.as_bytes()).unwrap().remove(0);
        let pb = parse_public(pub_b.as_bytes()).unwrap().remove(0);

        let i = info(&pa);
        assert_eq!(i.fingerprint, fp_a);
        assert_eq!(i.emails, vec!["ana@firma.ro".to_string()]);
        assert!(i.can_encrypt && !i.revoked);
        assert!(check_passphrase(&ka, "pw-a").is_ok());
        assert!(check_passphrase(&ka, "wrong").is_err());

        // Detached signature (PGP/MIME signed).
        let body = b"Content-Type: text/plain\r\n\r\nBuna ziua\r\n";
        let sig = sign_detached(&ka, "pw-a", body).unwrap();
        assert_eq!(verify_detached(sig.as_bytes(), body, &[pa.clone()]), SigCheck::Valid(fp_a.clone()));
        assert_eq!(verify_detached(sig.as_bytes(), b"tampered", &[pa.clone()]), SigCheck::Invalid);
        assert!(matches!(verify_detached(sig.as_bytes(), body, &[pb.clone()]), SigCheck::UnknownKey(_)));

        // Encrypt to Bogdan and to self, signed by Ana.
        let enc = encrypt(&[pb.clone(), pa.clone()], Some((&ka, "pw-a")), body.to_vec()).unwrap();
        assert!(enc.starts_with("-----BEGIN PGP MESSAGE-----"));
        let d = decrypt(enc.as_bytes(), &[(kb.clone(), "pw-b".into())], &[pa.clone()]).unwrap();
        assert_eq!(d.data, body);
        assert_eq!(d.signature, SigCheck::Valid(fp_a.clone()));
        // Ana can read her own Sent copy.
        assert_eq!(decrypt(enc.as_bytes(), &[(ka.clone(), "pw-a".into())], &[]).unwrap().data, body);
        // A stranger can't.
        let (sec_c, _, _) = generate("", "c@x.ro", "pw-c").unwrap();
        assert!(decrypt(enc.as_bytes(), &[(parse_secret(sec_c.as_bytes()).unwrap(), "pw-c".into())], &[]).is_err());
        // Binary key (Autocrypt keydata) round trip.
        let bin = binary_public(&pa).unwrap();
        assert_eq!(fingerprint(&parse_public(&bin).unwrap()[0].primary_key), fp_a);
    }

    #[test]
    fn email_from_user_id() {
        assert_eq!(email_of("Ana Pop <Ana@Firma.ro>").as_deref(), Some("ana@firma.ro"));
        assert_eq!(email_of("ana@firma.ro").as_deref(), Some("ana@firma.ro"));
        assert_eq!(email_of("Ana Pop"), None);
    }
}
