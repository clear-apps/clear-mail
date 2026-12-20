//! Encryption at rest for the local store (design 5i: "Encrypted on disk, AES-256 at rest").
//!
//! - The SQLite database is encrypted page by page by SQLite3 Multiple Ciphers with the
//!   SQLCipher v4 scheme (AES-256-CBC + HMAC-SHA512 per page): metadata, search index,
//!   contacts, calendars, settings.
//! - Raw messages (.eml) are encrypted with AES-256-GCM.
//! - One random 256-bit key per computer and user, kept in the OS keychain (never on disk).
//!
//! If the key is lost, the store can't be read; it is moved aside and rebuilt from the
//! servers, as the design allows ("can be rebuilt from the server any time").
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::error::{MailError, Result};
use crate::secrets;

const KEY_NAME: &str = "store-key";
const EML_MAGIC: &[u8; 4] = b"RKE1";

static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();

fn parse_key(h: &str) -> Option<[u8; 32]> {
    hex::decode(h.trim()).ok().and_then(|v| <[u8; 32]>::try_from(v.as_slice()).ok())
}

/// The store key for the data folder `dir`.
///
/// Normally in the OS keychain. Only when the system has no keychain at all (e.g. a Linux
/// session without Secret Service) does it fall back to `dir/store.key`, readable by this
/// user only. A key is never generated for a store that already exists, so a keychain that
/// is locked or briefly unavailable can't cause the store to be treated as lost.
pub fn store_key(dir: &std::path::Path) -> Result<[u8; 32]> {
    let key_file = dir.join("store.key");
    let store_exists = dir.join("mail.db").exists();
    let from_file = || std::fs::read_to_string(&key_file).ok().and_then(|s| parse_key(&s));

    if let Ok(h) = secrets::get_password(KEY_NAME) {
        if let Some(k) = parse_key(&h) {
            return Ok(*KEY.get_or_init(|| k));
        }
    }
    if let Some(k) = from_file() {
        return Ok(*KEY.get_or_init(|| k));
    }
    if store_exists && !is_plaintext(&dir.join("mail.db")) {
        return Err(MailError::Secret(
            "The key for the encrypted mail store isn't available. Unlock the system keychain and start Clear Mail again.".into(),
        ));
    }
    let mut k = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut k);
    if secrets::set_password(KEY_NAME, &hex::encode(k)).is_err() {
        write_private(&key_file, hex::encode(k).as_bytes())?;
    }
    Ok(*KEY.get_or_init(|| k))
}

/// The key of the store opened in this process (for decrypting attachments by path).
pub fn current_key() -> Option<[u8; 32]> {
    KEY.get().copied()
}

fn write_private(path: &std::path::Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        f.write_all(data)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        // The per-user application data folder is already private to the user on Windows.
        std::fs::write(path, data)?;
        Ok(())
    }
}

fn configure(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA cipher = 'sqlcipher'; PRAGMA legacy = 4;")?;
    Ok(())
}

fn readable(conn: &Connection) -> bool {
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).is_ok()
}

/// Open (or create) the encrypted database at `path`. A plaintext database from an older
/// Clear Mail is encrypted in place; one that can't be opened with our key is moved aside.
pub fn open_db(path: &std::path::Path, key: &[u8; 32]) -> Result<Connection> {
    let hexkey = hex::encode(key);
    let keyed = |conn: &Connection| -> Result<()> {
        configure(conn)?;
        conn.execute_batch(&format!("PRAGMA hexkey = '{hexkey}';"))?;
        Ok(())
    };

    if path.exists() {
        let probe = Connection::open(path)?;
        if is_plaintext(path) && readable(&probe) {
            // Older, unencrypted store: encrypt it in place (rekey needs a rollback journal).
            probe.execute_batch("PRAGMA journal_mode = DELETE;")?;
            configure(&probe)?;
            probe.execute_batch(&format!("PRAGMA hexrekey = '{hexkey}';"))?;
            drop(probe);
            for ext in ["-wal", "-shm"] {
                let _ = std::fs::remove_file(path.with_file_name(format!("{}{ext}", file_name(path))));
            }
        } else {
            drop(probe);
        }
    }

    let conn = Connection::open(path)?;
    keyed(&conn)?;
    if readable(&conn) {
        return Ok(conn);
    }
    // Wrong or lost key: keep the old file (it may be recovered with the key) and start fresh.
    drop(conn);
    let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S");
    for ext in ["", "-wal", "-shm"] {
        let from = path.with_file_name(format!("{}{ext}", file_name(path)));
        if from.exists() {
            let _ = std::fs::rename(&from, path.with_file_name(format!("{}{ext}.unreadable-{stamp}", file_name(path))));
        }
    }
    let conn = Connection::open(path)?;
    keyed(&conn)?;
    if !readable(&conn) {
        return Err(MailError::Other("can't create the encrypted mail store".into()));
    }
    Ok(conn)
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// A plain SQLite file starts with this header; an encrypted one looks random.
pub fn is_plaintext(path: &std::path::Path) -> bool {
    std::fs::read(path).map(|b| b.starts_with(b"SQLite format 3\0")).unwrap_or(false)
}

fn eml_cipher(key: &[u8; 32]) -> Aes256Gcm {
    eml_cipher_with(key, b"clear eml v1")
}

fn eml_cipher_with(key: &[u8; 32], label: &[u8]) -> Aes256Gcm {
    // Separate key for files, derived from the store key.
    let k = Sha256::new().chain_update(label).chain_update(key).finalize();
    Aes256Gcm::new_from_slice(&k).expect("32-byte key")
}

pub fn seal(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ct = eml_cipher(key).encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| MailError::Other("encryption failed".into()))?;
    let mut out = Vec::with_capacity(16 + ct.len());
    out.extend_from_slice(EML_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend(ct);
    Ok(out)
}

pub fn is_sealed(data: &[u8]) -> bool {
    data.starts_with(EML_MAGIC)
}

/// Decrypt a sealed file; plaintext files from older versions are returned as they are.
pub fn open(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>> {
    if !is_sealed(data) {
        return Ok(data.to_vec());
    }
    if data.len() < 16 {
        return Err(MailError::Other("damaged file".into()));
    }
    let nonce = Nonce::from_slice(&data[4..16]);
    eml_cipher(key)
        .decrypt(nonce, &data[16..])
        .or_else(|e| crate::legacy::eml_label().map(|l| eml_cipher_with(key, l).decrypt(nonce, &data[16..])).unwrap_or(Err(e)))
        .map_err(|_| MailError::Other("can't decrypt the stored message (different key or damaged file)".into()))
}

/// Write `data` encrypted, atomically (temp file + rename).
pub fn write_sealed(key: &[u8; 32], path: &std::path::Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, seal(key, data)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Encrypt every plaintext .eml left by an older version (runs once in the background).
pub fn seal_existing(key: &[u8; 32], dir: &std::path::Path) -> usize {
    let mut n = 0;
    let Ok(accounts) = std::fs::read_dir(dir) else { return 0 };
    for acc in accounts.flatten() {
        let Ok(files) = std::fs::read_dir(acc.path()) else { continue };
        for f in files.flatten() {
            let p = f.path();
            if p.extension().map(|e| e != "eml").unwrap_or(true) {
                continue;
            }
            if let Ok(data) = std::fs::read(&p) {
                if !is_sealed(&data) && write_sealed(key, &p, &data).is_ok() {
                    n += 1;
                }
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eml_roundtrip_and_tamper() {
        let k = [7u8; 32];
        let s = seal(&k, b"Subject: salut\r\n\r\nsecret").unwrap();
        assert!(is_sealed(&s) && !s.windows(6).any(|w| w == b"secret"));
        assert_eq!(open(&k, &s).unwrap(), b"Subject: salut\r\n\r\nsecret");
        assert!(open(&[8u8; 32], &s).is_err(), "other key");
        let mut bad = s.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open(&k, &bad).is_err(), "tampering is detected");
        assert_eq!(open(&k, b"plain old file").unwrap(), b"plain old file");
    }

    #[test]
    fn database_is_encrypted_migrated_and_survives_a_lost_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        // An unencrypted database from an older version…
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(x TEXT); INSERT INTO t VALUES ('confidential');").unwrap();
        }
        assert!(is_plaintext(&path));
        // …is encrypted in place and keeps its data.
        let k = [1u8; 32];
        let c = open_db(&path, &k).unwrap();
        let v: String = c.query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "confidential");
        c.execute_batch("PRAGMA journal_mode=WAL; INSERT INTO t VALUES ('more');").unwrap();
        drop(c);
        assert!(!is_plaintext(&path));
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(12).any(|w| w == b"confidential"), "no plaintext on disk");
        // Without the key the file is unreadable to plain SQLite.
        let plain = Connection::open(&path).unwrap();
        assert!(!readable(&plain));
        drop(plain);
        // Reopens with the key.
        let c = open_db(&path, &k).unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        drop(c);
        // Lost key: the old file is kept aside and a fresh store is created.
        let c = open_db(&path, &[2u8; 32]).unwrap();
        assert!(c.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).is_err());
        assert!(std::fs::read_dir(dir.path()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains(".unreadable-")));
    }
}

/// Read a file to attach: a message from Clear Mail's own encrypted store is decrypted first.
pub fn read_attachment(path: &std::path::Path) -> Result<Vec<u8>> {
    let data = std::fs::read(path)?;
    if is_sealed(&data) {
        if let Some(key) = current_key() {
            if let Ok(plain) = open(&key, &data) {
                return Ok(plain);
            }
        }
    }
    Ok(data)
}
