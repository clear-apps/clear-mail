//! Certificate revocation for S/MIME: OCSP (RFC 6960) first, then the CRL (RFC 5280) as a
//! fallback. Only the certificate's own issuer (its CA) is contacted, at the addresses written in
//! the certificate. Parsing and signature checks are pure functions so they can be tested offline.
use std::time::Duration;

use const_oid::db::rfc5912;
use const_oid::ObjectIdentifier;
use der::asn1::{Null, OctetString};
use der::{Any, Decode, Encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spki::AlgorithmIdentifierOwned;
use x509_cert::crl::CertificateList;
use x509_cert::ext::pkix::name::{DistributionPointName, GeneralName};
use x509_cert::ext::pkix::{AuthorityInfoAccessSyntax, CrlDistributionPoints, ExtendedKeyUsage};
use x509_cert::Certificate;
use x509_ocsp::{BasicOcspResponse, CertId, CertStatus, OcspRequest, OcspResponse, OcspResponseStatus, Request, ResponderId, TbsRequest};

use crate::smime;

const ID_AD_OCSP: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.48.1");
const ID_AD_CA_ISSUERS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.48.2");
const ID_KP_OCSP_SIGNING: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.9");
const ID_PKIX_OCSP_BASIC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.48.1.1");
/// Clock tolerance between this computer and the CA.
const SKEW: i64 = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Status {
    Good,
    Revoked { at: i64, reason: Option<String> },
    /// Couldn't tell (no revocation info, CA unreachable, stale or badly signed answer).
    Unknown { why: String },
}

impl Status {
    fn unknown(why: impl Into<String>) -> Self {
        Status::Unknown { why: why.into() }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Status::Good => "good",
            Status::Revoked { .. } => "revoked",
            Status::Unknown { .. } => "unknown",
        }
    }
}

fn ext<T: for<'a> Decode<'a>>(c: &Certificate, oid: ObjectIdentifier) -> Option<T> {
    let e = c.tbs_certificate().extensions().as_ref()?.iter().find(|e| e.extn_id == oid)?;
    T::from_der(e.extn_value.as_bytes()).ok()
}

fn uri(g: &GeneralName) -> Option<String> {
    match g {
        GeneralName::UniformResourceIdentifier(u) => Some(u.to_string()),
        _ => None,
    }
}

fn aia(c: &Certificate, method: ObjectIdentifier) -> Vec<String> {
    ext::<AuthorityInfoAccessSyntax>(c, const_oid::db::rfc5280::ID_PE_AUTHORITY_INFO_ACCESS)
        .map(|a| a.0.iter().filter(|d| d.access_method == method).filter_map(|d| uri(&d.access_location)).collect())
        .unwrap_or_default()
}

pub fn ocsp_urls(c: &Certificate) -> Vec<String> {
    aia(c, ID_AD_OCSP).into_iter().filter(|u| u.starts_with("http")).collect()
}

pub fn ca_issuer_urls(c: &Certificate) -> Vec<String> {
    aia(c, ID_AD_CA_ISSUERS).into_iter().filter(|u| u.starts_with("http")).collect()
}

pub fn crl_urls(c: &Certificate) -> Vec<String> {
    let Some(dps) = ext::<CrlDistributionPoints>(c, const_oid::db::rfc5280::ID_CE_CRL_DISTRIBUTION_POINTS) else { return vec![] };
    dps.0
        .iter()
        .filter_map(|dp| match &dp.distribution_point {
            Some(DistributionPointName::FullName(names)) => Some(names.iter().filter_map(uri).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .filter(|u| u.starts_with("http"))
        .collect()
}

fn hash_with(alg: ObjectIdentifier, data: &[u8]) -> Option<Vec<u8>> {
    if alg == rfc5912::ID_SHA_1 {
        Some(sha1::Sha1::digest(data).to_vec())
    } else if alg == rfc5912::ID_SHA_256 {
        Some(Sha256::digest(data).to_vec())
    } else {
        None
    }
}

fn cert_id(leaf: &Certificate, issuer: &Certificate) -> Option<CertId> {
    let name = issuer.tbs_certificate().subject().to_der().ok()?;
    let key = issuer.tbs_certificate().subject_public_key_info().subject_public_key.raw_bytes();
    Some(CertId {
        hash_algorithm: AlgorithmIdentifierOwned { oid: rfc5912::ID_SHA_1, parameters: Some(Any::encode_from(&Null).ok()?) },
        issuer_name_hash: OctetString::new(hash_with(rfc5912::ID_SHA_1, &name)?).ok()?,
        issuer_key_hash: OctetString::new(hash_with(rfc5912::ID_SHA_1, key)?).ok()?,
        serial_number: leaf.tbs_certificate().serial_number().clone(),
    })
}

/// DER OCSP request for `leaf` (unsigned, no nonce: CAs answer from pre-signed caches).
pub fn ocsp_request(leaf: &Certificate, issuer: &Certificate) -> Option<Vec<u8>> {
    let req = OcspRequest {
        tbs_request: TbsRequest {
            version: Default::default(),
            requestor_name: None,
            request_list: vec![Request { req_cert: cert_id(leaf, issuer)?, single_request_extensions: None }],
            request_extensions: None,
        },
        optional_signature: None,
    };
    req.to_der().ok()
}

fn id_matches(id: &CertId, leaf: &Certificate, issuer: &Certificate) -> bool {
    let alg = id.hash_algorithm.oid;
    let (Ok(name), key) = (issuer.tbs_certificate().subject().to_der(), issuer.tbs_certificate().subject_public_key_info().subject_public_key.raw_bytes()) else {
        return false;
    };
    &id.serial_number == leaf.tbs_certificate().serial_number()
        && hash_with(alg, &name).is_some_and(|h| h == id.issuer_name_hash.as_bytes())
        && hash_with(alg, key).is_some_and(|h| h == id.issuer_key_hash.as_bytes())
}

fn has_ocsp_signing(c: &Certificate) -> bool {
    ext::<ExtendedKeyUsage>(c, const_oid::db::rfc5280::ID_CE_EXT_KEY_USAGE).is_some_and(|e| e.0.contains(&ID_KP_OCSP_SIGNING))
}

fn responder_is(id: &ResponderId, c: &Certificate) -> bool {
    match id {
        ResponderId::ByName(n) => n == c.tbs_certificate().subject(),
        ResponderId::ByKey(k) => sha1::Sha1::digest(c.tbs_certificate().subject_public_key_info().subject_public_key.raw_bytes()).as_slice() == k.as_bytes(),
    }
}

fn reason(r: impl std::fmt::Debug) -> String {
    format!("{r:?}")
}

/// Status from a DER OCSP response. The answer must be signed by the issuer itself, or by a
/// responder certificate the issuer signed for OCSP (id-kp-OCSPSigning), and must be current.
pub fn ocsp_status(resp_der: &[u8], leaf: &Certificate, issuer: &Certificate, now: i64) -> Status {
    let Ok(resp) = OcspResponse::from_der(resp_der) else { return Status::unknown("unreadable OCSP answer") };
    if resp.response_status != OcspResponseStatus::Successful {
        return Status::unknown(format!("OCSP responder said {:?}", resp.response_status));
    }
    let Some(bytes) = resp.response_bytes.filter(|b| b.response_type == ID_PKIX_OCSP_BASIC) else { return Status::unknown("no basic OCSP answer") };
    let Ok(basic) = BasicOcspResponse::from_der(bytes.response.as_bytes()) else { return Status::unknown("unreadable OCSP answer") };
    let Ok(tbs) = basic.tbs_response_data.to_der() else { return Status::unknown("unreadable OCSP answer") };
    let sig = basic.signature.raw_bytes();
    let alg = basic.signature_algorithm.oid;
    let rid = &basic.tbs_response_data.responder_id;
    let signed = (responder_is(rid, issuer) && smime::verify_by(issuer, alg, None, &tbs, sig))
        || basic.certs.iter().flatten().any(|c| {
            responder_is(rid, c) && has_ocsp_signing(c) && smime::signed_by(c, issuer) && smime::verify_by(c, alg, None, &tbs, sig)
        });
    if !signed {
        return Status::unknown("OCSP answer not signed by the certificate's issuer");
    }
    let Some(single) = basic.tbs_response_data.responses.iter().find(|r| id_matches(&r.cert_id, leaf, issuer)) else {
        return Status::unknown("OCSP answer is about another certificate");
    };
    let this_update = single.this_update.0.to_unix_duration().as_secs() as i64;
    let next_update = single.next_update.map(|t| t.0.to_unix_duration().as_secs() as i64);
    if this_update > now + SKEW || next_update.is_some_and(|n| n + SKEW < now) {
        return Status::unknown("OCSP answer is out of date");
    }
    match &single.cert_status {
        CertStatus::Good(_) => Status::Good,
        CertStatus::Revoked(info) => Status::Revoked {
            at: info.revocation_time.0.to_unix_duration().as_secs() as i64,
            reason: info.revocation_reason.map(reason),
        },
        CertStatus::Unknown(_) => Status::unknown("the CA doesn't know this certificate"),
    }
}

/// Status from a DER (or PEM) CRL signed by `issuer`.
pub fn crl_status(crl: &[u8], leaf: &Certificate, issuer: &Certificate, now: i64) -> Status {
    let der = if crl.starts_with(b"-----") { pem_body(crl) } else { crl.to_vec() };
    let Ok(list) = CertificateList::from_der(&der) else { return Status::unknown("unreadable CRL") };
    let tbs = &list.tbs_cert_list;
    if &tbs.issuer != issuer.tbs_certificate().subject() {
        return Status::unknown("CRL from another issuer");
    }
    let (Ok(tbs_der), Some(sig)) = (tbs.to_der(), list.signature.as_bytes()) else { return Status::unknown("unreadable CRL") };
    if !smime::verify_by(issuer, list.signature_algorithm.oid, None, &tbs_der, sig) {
        return Status::unknown("CRL not signed by the certificate's issuer");
    }
    if tbs.next_update.is_some_and(|n| (n.to_unix_duration().as_secs() as i64) + SKEW < now) {
        return Status::unknown("CRL is out of date");
    }
    let serial = &leaf.tbs_certificate().serial_number();
    match tbs.revoked_certificates.iter().flatten().find(|r| &r.serial_number == *serial) {
        Some(r) => Status::Revoked { at: r.revocation_date.to_unix_duration().as_secs() as i64, reason: None },
        None => Status::Good,
    }
}

fn pem_body(pem: &[u8]) -> Vec<u8> {
    use base64::Engine;
    let t = String::from_utf8_lossy(pem);
    let b: String = t.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    base64::engine::general_purpose::STANDARD.decode(b).unwrap_or_default()
}

/// The certificate that signed `leaf`: from `pool` (the message's certificates), the operating
/// system's roots, `extra` (user-imported), or downloaded from the CA's "CA Issuers" address.
pub async fn find_issuer(client: &reqwest::Client, leaf: &Certificate, pool: &[Certificate], extra: &[Certificate]) -> Option<Certificate> {
    if let Some(c) = pool.iter().chain(extra.iter()).chain(smime::os_roots().iter()).find(|c| *c != leaf && smime::signed_by(leaf, c)) {
        return Some(c.clone());
    }
    for url in ca_issuer_urls(leaf) {
        let Ok(r) = client.get(&url).send().await else { continue };
        let Ok(b) = r.bytes().await else { continue };
        let der = if b.starts_with(b"-----") { pem_body(&b) } else { b.to_vec() };
        if let Ok(c) = Certificate::from_der(&der) {
            if smime::signed_by(leaf, &c) {
                return Some(c);
            }
        }
    }
    None
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(8)).build().unwrap_or_default()
}

/// Ask the CA: OCSP first, then each CRL. Self-signed certificates have nobody to ask.
pub async fn check(leaf: &Certificate, pool: &[Certificate], extra: &[Certificate]) -> Status {
    if leaf.tbs_certificate().issuer() == leaf.tbs_certificate().subject() {
        return Status::unknown("self-signed certificate: no revocation information");
    }
    let ocsp = ocsp_urls(leaf);
    let crls = crl_urls(leaf);
    if ocsp.is_empty() && crls.is_empty() {
        return Status::unknown("the certificate names no OCSP or CRL address");
    }
    let client = client();
    let Some(issuer) = find_issuer(&client, leaf, pool, extra).await else { return Status::unknown("issuer certificate not found") };
    let now = chrono::Utc::now().timestamp();
    let mut last = Status::unknown("CA not reachable");
    if let Some(req) = ocsp_request(leaf, &issuer) {
        for url in &ocsp {
            let sent = client.post(url).header("Content-Type", "application/ocsp-request").body(req.clone()).send().await;
            if let Ok(r) = sent {
                if let Ok(b) = r.bytes().await {
                    match ocsp_status(&b, leaf, &issuer, now) {
                        s @ (Status::Good | Status::Revoked { .. }) => return s,
                        s => last = s,
                    }
                }
            }
        }
    }
    for url in &crls {
        if let Ok(r) = client.get(url).send().await {
            if let Ok(b) = r.bytes().await {
                match crl_status(&b, leaf, &issuer, now) {
                    s @ (Status::Good | Status::Revoked { .. }) => return s,
                    s => last = s,
                }
            }
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use der::asn1::{BitString, GeneralizedTime};
    use rsa::RsaPrivateKey;
    use sha2::Sha256;
    use rsa::signature::{SignatureEncoding, Signer};
    use x509_cert::builder::{Builder, CertificateBuilder};
    use x509_cert::crl::{RevokedCert, TbsCertList};
    use x509_cert::serial_number::SerialNumber;
    use x509_cert::time::{Time, Validity};
    use x509_ocsp::{OcspGeneralizedTime, ResponseBytes, ResponseData, SingleResponse};

    type Key = rsa::pkcs1v15::SigningKey<Sha256>;

    fn make_ca() -> (Key, Certificate) {
        let key = RsaPrivateKey::new(&mut rand10::rng(), 2048).unwrap();
        let signer = Key::new(key.clone());
        let spki = spki::SubjectPublicKeyInfoOwned::from_key(&key.to_public_key()).unwrap();
        let b = CertificateBuilder::new(
            crate::smime::tests::profile("CN=Test CA", None, true),
            SerialNumber::from(1u32),
            Validity::from_now(Duration::from_secs(86_400)).unwrap(),
            spki,
        )
        .unwrap();
        let cert = b.build::<_, rsa::pkcs1v15::Signature>(&signer).unwrap();
        (Key::new(key), cert)
    }

    fn leaf(ca_key: &Key, ca: &Certificate, serial: u32) -> Certificate {
        let key = p256::SecretKey::random(&mut rand10::rng());
        let spki = spki::SubjectPublicKeyInfoOwned::from_key(&key.public_key()).unwrap();
        let profile = crate::smime::tests::profile("CN=Ana", Some(ca.tbs_certificate().subject().clone()), false);
        let b = CertificateBuilder::new(profile, SerialNumber::from(serial), Validity::from_now(Duration::from_secs(3600)).unwrap(), spki).unwrap();
        b.build::<_, rsa::pkcs1v15::Signature>(ca_key).unwrap()
    }

    fn sha256_rsa() -> AlgorithmIdentifierOwned {
        AlgorithmIdentifierOwned { oid: rfc5912::SHA_256_WITH_RSA_ENCRYPTION, parameters: Some(Any::encode_from(&Null).unwrap()) }
    }

    fn gt(t: i64) -> GeneralizedTime {
        GeneralizedTime::from_unix_duration(Duration::from_secs(t as u64)).unwrap()
    }

    fn ocsp_answer(signer: &Key, responder: &Certificate, leaf: &Certificate, issuer: &Certificate, status: CertStatus, now: i64) -> Vec<u8> {
        let data = ResponseData {
            version: Default::default(),
            responder_id: ResponderId::ByName(responder.tbs_certificate().subject().clone()),
            produced_at: OcspGeneralizedTime(gt(now)),
            responses: vec![SingleResponse {
                cert_id: cert_id(leaf, issuer).unwrap(),
                cert_status: status,
                this_update: OcspGeneralizedTime(gt(now - 60)),
                next_update: Some(OcspGeneralizedTime(gt(now + 86_400))),
                single_extensions: None,
            }],
            response_extensions: None,
        };
        let sig = signer.sign(&data.to_der().unwrap()).to_vec();
        let basic = BasicOcspResponse { tbs_response_data: data, signature_algorithm: sha256_rsa(), signature: BitString::from_bytes(&sig).unwrap(), certs: None };
        OcspResponse {
            response_status: OcspResponseStatus::Successful,
            response_bytes: Some(ResponseBytes { response_type: ID_PKIX_OCSP_BASIC, response: OctetString::new(basic.to_der().unwrap()).unwrap() }),
        }
        .to_der()
        .unwrap()
    }

    fn crl(signer: &Key, issuer: &Certificate, revoked: &[u32], now: i64) -> Vec<u8> {
        let t = |s: i64| Time::GeneralTime(gt(s));
        let tbs = TbsCertList {
            version: x509_cert::Version::V2,
            signature: sha256_rsa(),
            issuer: issuer.tbs_certificate().subject().clone(),
            this_update: t(now - 60),
            next_update: Some(t(now + 86_400)),
            revoked_certificates: if revoked.is_empty() {
                None
            } else {
                Some(revoked.iter().map(|s| RevokedCert { serial_number: SerialNumber::from(*s), revocation_date: t(now - 3600), crl_entry_extensions: None }).collect())
            },
            crl_extensions: None,
        };
        let sig = signer.sign(&tbs.to_der().unwrap()).to_vec();
        CertificateList { tbs_cert_list: tbs, signature_algorithm: sha256_rsa(), signature: BitString::from_bytes(&sig).unwrap() }.to_der().unwrap()
    }

    #[test]
    fn ocsp_answers_are_checked() {
        let now = chrono::Utc::now().timestamp();
        let (ca_key, ca) = make_ca();
        let ana = leaf(&ca_key, &ca, 42);
        assert!(ocsp_request(&ana, &ca).is_some());
        let good = ocsp_answer(&ca_key, &ca, &ana, &ca, CertStatus::good(), now);
        assert_eq!(ocsp_status(&good, &ana, &ca, now), Status::Good);
        let rev = ocsp_answer(&ca_key, &ca, &ana, &ca, CertStatus::revoked(x509_ocsp::RevokedInfo { revocation_time: OcspGeneralizedTime(gt(now - 10)), revocation_reason: None }), now);
        assert!(matches!(ocsp_status(&rev, &ana, &ca, now), Status::Revoked { .. }));
        // Signed by someone else → not believed.
        let (evil_key, evil) = make_ca();
        let forged = ocsp_answer(&evil_key, &evil, &ana, &ca, CertStatus::good(), now);
        assert_eq!(ocsp_status(&forged, &ana, &ca, now).label(), "unknown");
        // Stale answer → unknown.
        assert_eq!(ocsp_status(&good, &ana, &ca, now + 3 * 86_400).label(), "unknown");
        // Answer about another certificate → unknown.
        let bob = leaf(&ca_key, &ca, 43);
        assert_eq!(ocsp_status(&good, &bob, &ca, now).label(), "unknown");
    }

    #[test]
    fn crls_are_checked() {
        let now = chrono::Utc::now().timestamp();
        let (ca_key, ca) = make_ca();
        let ana = leaf(&ca_key, &ca, 42);
        assert_eq!(crl_status(&crl(&ca_key, &ca, &[7, 9], now), &ana, &ca, now), Status::Good);
        assert!(matches!(crl_status(&crl(&ca_key, &ca, &[7, 42], now), &ana, &ca, now), Status::Revoked { .. }));
        assert_eq!(crl_status(&crl(&ca_key, &ca, &[], now), &ana, &ca, now), Status::Good);
        let (evil_key, _) = make_ca();
        assert_eq!(crl_status(&crl(&evil_key, &ca, &[], now), &ana, &ca, now).label(), "unknown");
        assert_eq!(crl_status(&crl(&ca_key, &ca, &[], now), &ana, &ca, now + 3 * 86_400).label(), "unknown");
    }
}

// ── engine: cached checks, reading pane, sending ────────────────────────────

#[derive(Serialize, Deserialize)]
struct Cached {
    status: Status,
    at: i64,
}

impl crate::MailEngine {
    /// Settings › Security: "Check whether certificates were revoked" (contacts the certificate's CA).
    pub fn revocation_enabled(&self) -> bool {
        self.db(|s| s.setting("revocation_check")).ok().flatten().as_deref() != Some("off")
    }

    pub fn set_revocation_enabled(&self, on: bool) -> crate::error::Result<()> {
        self.db(|s| s.set_setting("revocation_check", if on { "on" } else { "off" }))
    }

    fn cached(&self, fp: &str) -> Option<Status> {
        let c: Cached = self.db(|s| s.setting(&format!("rev:{fp}"))).ok().flatten().and_then(|j| serde_json::from_str(&j).ok())?;
        let age = chrono::Utc::now().timestamp() - c.at;
        // Revocation is final; "good" is re-asked daily, "unknown" hourly.
        let fresh = match c.status {
            Status::Revoked { .. } => true,
            Status::Good => age < 86_400,
            Status::Unknown { .. } => age < 3_600,
        };
        fresh.then_some(c.status)
    }

    pub(crate) fn is_revoked_cached(&self, fp: &str) -> bool {
        matches!(self.cached(fp), Some(Status::Revoked { .. }))
    }

    /// Revocation status of `cert` (cached; asks the CA at most once a day).
    pub async fn revocation_status(&self, cert: &Certificate, pool: &[Certificate]) -> Status {
        let fp = smime::info(cert).fingerprint;
        if let Some(s) = self.cached(&fp) {
            return s;
        }
        if !self.revocation_enabled() {
            return Status::unknown("revocation checks are turned off");
        }
        let extra = self.user_roots();
        let s = tokio::time::timeout(Duration::from_secs(15), check(cert, pool, &extra)).await.unwrap_or_else(|_| Status::unknown("the CA didn't answer in time"));
        let j = serde_json::to_string(&Cached { status: s.clone(), at: chrono::Utc::now().timestamp() }).unwrap_or_default();
        let _ = self.db(|st| st.set_setting(&format!("rev:{fp}"), &j));
        s
    }

    /// Reading pane: a valid S/MIME signature from a revoked certificate is not trusted.
    /// `ask` = contact the CA when nothing is cached (otherwise the status stays unset).
    pub(crate) async fn annotate_revocation(&self, info: &mut crate::model::SecurityInfo, ask: bool) {
        if info.method != "smime" || info.signature != "valid" {
            return;
        }
        let certs: Vec<Certificate> = info.chain.iter().filter_map(|d| smime::parse_cert(d).ok()).collect();
        let Some(signer) = certs.iter().find(|c| info.fingerprint.as_deref() == Some(smime::info(c).fingerprint.as_str())).cloned() else { return };
        let s = match self.cached(&smime::info(&signer).fingerprint) {
            Some(s) => s,
            None if ask => self.revocation_status(&signer, &certs).await,
            None => return,
        };
        info.revocation = Some(s.label().into());
        match s {
            Status::Revoked { at, reason } => {
                info.trusted = false;
                let when = chrono::DateTime::from_timestamp(at, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
                info.revocation_detail = Some(match reason {
                    Some(r) => format!("revoked on {when} ({r})"),
                    None => format!("revoked on {when}"),
                });
            }
            Status::Unknown { why } => info.revocation_detail = Some(why),
            Status::Good => {}
        }
    }

    /// The reading pane asks this after showing a message, so opening mail never waits for a CA.
    pub async fn message_revocation(&self, id: i64) -> crate::error::Result<Option<crate::model::SecurityInfo>> {
        let raw = self.raw(id).await?;
        let Some((_, mut info)) = self.open_secure(&raw) else { return Ok(None) };
        self.annotate_revocation(&mut info, true).await;
        Ok(Some(info))
    }

    /// Before sending S/MIME-encrypted mail: ask the CAs about each recipient certificate; a
    /// revoked one stops the message (the user must get a new certificate from that person).
    pub(crate) async fn check_recipient_revocation(&self, msg: &crate::model::OutgoingMessage) -> crate::error::Result<()> {
        let Some(p) = &msg.security else { return Ok(()) };
        if !p.encrypt || p.method.as_deref() == Some("pgp") {
            return Ok(());
        }
        let mut revoked = vec![];
        for a in msg.to.iter().chain(&msg.cc).chain(&msg.bcc) {
            for cert in self.smime_certs_for(&a.email) {
                if matches!(self.revocation_status(&cert, &[]).await, Status::Revoked { .. }) {
                    revoked.push(a.email.clone());
                }
            }
        }
        if revoked.is_empty() {
            Ok(())
        } else {
            Err(crate::error::MailError::Other(format!(
                "The S/MIME certificate of {} was revoked by its issuer. Ask them for a signed message with their new certificate.",
                revoked.join(", ")
            )))
        }
    }
}

#[cfg(test)]
mod live_tests {
    /// Live check against real CAs: CLEAR_REVOCATION_CHAIN=<pem with leaf first, then issuer>
    /// CLEAR_REVOCATION_EXPECT=good|revoked cargo test live_revocation -- --ignored
    #[tokio::test]
    #[ignore]
    async fn live_revocation() {
        use der::DecodePem;
        let pem = std::fs::read_to_string(std::env::var("CLEAR_REVOCATION_CHAIN").unwrap()).unwrap();
        let certs: Vec<x509_cert::Certificate> = pem
            .split("-----END CERTIFICATE-----")
            .filter(|p| p.contains("BEGIN CERTIFICATE"))
            .map(|p| x509_cert::Certificate::from_pem(format!("{}-----END CERTIFICATE-----\n", p.trim_start()).as_bytes()).unwrap())
            .collect();
        let leaf = &certs[0];
        eprintln!("ocsp={:?} crl={:?}", super::ocsp_urls(leaf), super::crl_urls(leaf));
        let s = super::check(leaf, &certs[1..], &[]).await;
        eprintln!("status: {s:?}");
        assert_eq!(s.label(), std::env::var("CLEAR_REVOCATION_EXPECT").unwrap());
    }
}
