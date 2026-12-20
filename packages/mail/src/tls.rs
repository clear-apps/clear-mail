//! One TLS trust policy for every connection Clear Mail makes (IMAP, SMTP, ManageSieve,
//! CalDAV/CardDAV, autodetection, OAuth, Web Key Directory):
//!
//! 1. public certificate authorities (Mozilla's list, built in);
//! 2. the operating system's trusted roots — a company CA deployed by IT works without setup;
//! 3. certificates the user imported in Settings › Security — the CA of a self-hosted server,
//!    or the server's own self-signed certificate.
//!
//! Nothing is ever accepted without a valid chain to one of these: there is no "ignore
//! certificate errors" switch.
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use serde::Serialize;

use crate::error::{MailError, Result};
use crate::MailEngine;

static EXTRA: RwLock<Vec<Vec<u8>>> = RwLock::new(Vec::new());
const SETTING: &str = "tls:roots";

fn native() -> &'static Vec<CertificateDer<'static>> {
    static N: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    N.get_or_init(|| rustls_native_certs::load_native_certs().certs)
}

pub fn set_extra_roots(ders: Vec<Vec<u8>>) {
    if let Ok(mut e) = EXTRA.write() {
        *e = ders;
    }
}

fn extra() -> Vec<Vec<u8>> {
    EXTRA.read().map(|e| e.clone()).unwrap_or_default()
}

pub fn root_store() -> rustls::RootCertStore {
    let mut s = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    s.add_parsable_certificates(native().iter().cloned());
    s.add_parsable_certificates(extra().into_iter().map(CertificateDer::from));
    s
}

pub fn client_config() -> Arc<rustls::ClientConfig> {
    Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .with_root_certificates(root_store())
            .with_no_client_auth(),
    )
}

/// HTTPS client with the same trust (CalDAV, autoconfig, OAuth, WKD).
pub fn http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .use_preconfigured_tls((*client_config()).clone())
        .timeout(timeout)
        .build()
        .unwrap_or_default()
}

/// SMTP (lettre) TLS parameters with the same trust.
pub fn smtp_tls(host: &str) -> Result<lettre::transport::smtp::client::TlsParameters> {
    use lettre::transport::smtp::client::{Certificate, TlsParameters};
    let mut b = TlsParameters::builder(host.to_string());
    for der in native().iter().map(|c| c.to_vec()).chain(extra()) {
        if let Ok(c) = Certificate::from_der(der) {
            b = b.add_root_certificate(c);
        }
    }
    b.build_rustls().map_err(|e| MailError::Smtp(e.to_string()))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerCert {
    pub fingerprint: String,
    pub subject: String,
    pub issuer: String,
    pub not_after: i64,
    /// A certificate authority (signs server certificates) vs one server's own certificate.
    pub is_ca: bool,
}

fn describe(der: &[u8]) -> Option<ServerCert> {
    let c = crate::smime::parse_cert(der).ok()?;
    let i = crate::smime::info(&c);
    let is_ca = c
        .tbs_certificate()
        .extensions()
        .into_iter()
        .flatten()
        .filter(|e| e.extn_id == const_oid::db::rfc5280::ID_CE_BASIC_CONSTRAINTS)
        .any(|e| <x509_cert::ext::pkix::BasicConstraints as der::Decode>::from_der(e.extn_value.as_bytes()).map(|b| b.ca).unwrap_or(false));
    Some(ServerCert { fingerprint: i.fingerprint, subject: i.subject, issuer: i.issuer, not_after: i.not_after, is_ca })
}

impl MailEngine {
    /// Load the user's server certificates into the trust policy (at startup).
    pub(crate) fn load_server_certs(&self) {
        set_extra_roots(self.server_cert_ders());
    }

    fn server_cert_ders(&self) -> Vec<Vec<u8>> {
        use base64::Engine as _;
        let list: Vec<String> = self.db(|s| s.setting(SETTING)).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        list.iter().filter_map(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()).collect()
    }

    fn save_server_certs(&self, ders: &[Vec<u8>]) -> Result<()> {
        use base64::Engine as _;
        let list: Vec<String> = ders.iter().map(|d| base64::engine::general_purpose::STANDARD.encode(d)).collect();
        self.db(|s| s.set_setting(SETTING, &serde_json::to_string(&list).unwrap_or_default()))?;
        set_extra_roots(ders.to_vec());
        Ok(())
    }

    pub fn server_certs(&self) -> Vec<ServerCert> {
        self.server_cert_ders().iter().filter_map(|d| describe(d)).collect()
    }

    /// Trust a company CA or a self-hosted server's certificate (.crt / .cer / .pem, one or a chain).
    pub fn add_server_cert(&self, data: &[u8]) -> Result<Vec<ServerCert>> {
        let text = String::from_utf8_lossy(data);
        let ders: Vec<Vec<u8>> = if text.contains("-----BEGIN CERTIFICATE-----") {
            x509_cert::Certificate::load_pem_chain(data)
                .map_err(|_| MailError::Other("can't read the certificate".into()))?
                .iter()
                .map(crate::smime::cert_der)
                .collect()
        } else {
            vec![crate::smime::cert_der(&crate::smime::parse_cert(data)?)]
        };
        let mut all = self.server_cert_ders();
        let mut added = vec![];
        for d in ders {
            let info = describe(&d).ok_or_else(|| MailError::Other("not a certificate".into()))?;
            if !all.contains(&d) {
                all.push(d);
            }
            added.push(info);
        }
        self.save_server_certs(&all)?;
        Ok(added)
    }

    pub fn remove_server_cert(&self, fingerprint: &str) -> Result<()> {
        let all: Vec<Vec<u8>> = self.server_cert_ders().into_iter().filter(|d| describe(d).map(|c| c.fingerprint != fingerprint).unwrap_or(true)).collect();
        self.save_server_certs(&all)
    }
}
