//! The certificate the window is served with to other devices on the
//! network (docs/lan-window.md, option a).
//!
//! Self-signed, made on first use by `rcgen`: an ECDSA P-256 key, valid
//! for [`VALID_DAYS`], with this PC's name (`name` and `name.local`) and its
//! LAN IPv4 addresses as subject alternative names. Kept in the secrets
//! folder ([`FILE`], written with `private_files::write_private`, so only
//! the owner, SYSTEM and Administrators can read the key), and made again
//! when an address it doesn't name appears or it nears its end.
//!
//! A phone can't check a self-signed certificate, so it warns once; the
//! owner compares the SHA-256 [`fingerprint`] the Network page shows with
//! the one on the phone's warning page before going on.

// =============================================================================
// Imports
// =============================================================================

use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, KeyPair,
    KeyUsagePurpose, SanType, PKCS_ECDSA_P256_SHA256,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::time::civil_from_days;
use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

/// The certificate's file in the secrets folder.
pub const FILE: &str = "lan-window-cert.json";

/// How long a certificate is valid, days (under the 825 days Apple's
/// devices accept).
pub const VALID_DAYS: u64 = 800;

/// A certificate is made again this many days before its end.
pub const RENEW_DAYS: u64 = 30;

const DAY: u64 = 86_400;

// =============================================================================
// Types
// =============================================================================

/// Why a certificate couldn't be made or used.
#[derive(Debug, thiserror::Error)]
pub enum CertError {
    /// `rcgen` refused.
    #[error("couldn't make the certificate: {0}")]
    Make(#[from] rcgen::Error),
    /// `rustls` refused the certificate or key.
    #[error("couldn't use the certificate: {0}")]
    Tls(#[from] rustls::Error),
    /// Reading or writing its file.
    #[error("couldn't keep the certificate: {0}")]
    Io(#[from] io::Error),
}

/// A certificate and its key.
#[derive(Clone)]
pub struct Cert {
    /// The names and addresses it is for, in order.
    pub names: Vec<String>,
    /// The certificate (DER).
    pub der: Vec<u8>,
    /// Its key (PKCS #8 DER). Never logged.
    key: Vec<u8>,
    /// When it ends, seconds since 1970.
    pub not_after: u64,
}

/// The file, with the DER in hex.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    names: Vec<String>,
    cert: String,
    key: String,
    not_after: u64,
}

// =============================================================================
// Public API
// =============================================================================

impl std::fmt::Debug for Cert {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cert")
            .field("names", &self.names)
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

impl Drop for Cert {
    fn drop(&mut self) {
        self.key.fill(0);
        std::hint::black_box(&mut self.key);
    }
}

impl Cert {
    /// A new certificate for `names` (DNS names, or IP addresses), valid
    /// from a day before `now` for [`VALID_DAYS`].
    ///
    /// # Errors
    /// If `rcgen` refuses a name or can't make the key.
    pub fn generate(names: &[String], now: SystemTime) -> Result<Self, CertError> {
        let now_s = seconds(now);
        let mut params = CertificateParams::default();
        params.subject_alt_names = names
            .iter()
            .map(|name| match name.parse::<IpAddr>() {
                Ok(ip) => Ok(SanType::IpAddress(ip)),
                Err(_) => Ok(SanType::DnsName(name.clone().try_into()?)),
            })
            .collect::<Result<_, rcgen::Error>>()?;
        let mut subject = DistinguishedName::new();
        let host = names.first().map_or("this PC", String::as_str);
        subject.push(DnType::CommonName, format!("Blueteeth on {host}"));
        subject.push(DnType::OrganizationName, "Blueteeth (self-signed)");
        params.distinguished_name = subject;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let not_before = now_s.saturating_sub(DAY);
        let not_after = now_s.saturating_add(VALID_DAYS * DAY);
        let (y, m, d) = ymd(not_before);
        params.not_before = rcgen::date_time_ymd(y, m, d);
        let (y, m, d) = ymd(not_after);
        params.not_after = rcgen::date_time_ymd(y, m, d);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let cert = params.self_signed(&key)?;
        Ok(Self {
            names: names.to_vec(),
            der: cert.der().to_vec(),
            key: key.serialize_der(),
            // `date` keeps only the day: the end is that day's start.
            not_after: not_after - not_after % DAY,
        })
    }

    /// Whether it names every one of `names` and isn't near its end.
    #[must_use]
    pub fn fits(&self, names: &[String], now: SystemTime) -> bool {
        names.iter().all(|n| self.names.contains(n))
            && seconds(now).saturating_add(RENEW_DAYS * DAY) < self.not_after
    }

    /// Its SHA-256 fingerprint as browsers show it: `AB:CD:…`, 32 pairs.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.der)
    }

    /// The TLS settings to serve it with (TLS 1.2 and 1.3, `aws-lc-rs`).
    ///
    /// # Errors
    /// If `rustls` refuses the certificate or key.
    pub fn server_config(&self) -> Result<Arc<ServerConfig>, CertError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
            )?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }

    /// Reads the certificate kept in `dir`, if there is one.
    ///
    /// # Errors
    /// An I/O error other than there being none, or a damaged file.
    pub fn load(dir: &Path) -> io::Result<Option<Self>> {
        let text = match private_files::read_to_string(&dir.join(FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let stored: Stored = serde_json::from_str(&text)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
        let bad = || io::Error::new(ErrorKind::InvalidData, "not hex");
        Ok(Some(Self {
            names: stored.names,
            der: from_hex(&stored.cert).ok_or_else(bad)?,
            key: from_hex(&stored.key).ok_or_else(bad)?,
            not_after: stored.not_after,
        }))
    }

    /// Keeps it in `dir` (made if missing), owner-only.
    ///
    /// # Errors
    /// Any I/O error.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        private_files::create_dir(dir)?;
        let stored = Stored {
            names: self.names.clone(),
            cert: to_hex(&self.der),
            key: to_hex(&self.key),
            not_after: self.not_after,
        };
        let mut text = serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?;
        let written = private_files::write_private(&dir.join(FILE), &text);
        text.fill(0);
        let mut key = stored.key.into_bytes();
        key.fill(0);
        written
    }
}

/// The certificate for `names`: the one kept in `dir` if it [fits](Cert::fits),
/// else a new one (kept there). `true` with it if it is new. Without a
/// folder (tests), always new and kept nowhere.
///
/// # Errors
/// If a new one can't be made or kept.
pub fn obtain(
    dir: Option<&Path>,
    names: &[String],
    now: SystemTime,
) -> Result<(Cert, bool), CertError> {
    if let Some(dir) = dir {
        match Cert::load(dir) {
            Ok(Some(cert)) if cert.fits(names, now) && cert.server_config().is_ok() => {
                return Ok((cert, false));
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("window: the certificate file can't be read ({e}); making a new one")
            }
        }
    }
    let cert = Cert::generate(names, now)?;
    if let Some(dir) = dir {
        cert.save(dir)?;
    }
    Ok((cert, true))
}

/// The SHA-256 fingerprint of `der`: `AB:CD:…`.
#[must_use]
pub fn fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    digest
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The names other devices may reach this PC by: its name in lower case
/// and `<name>.local` (if it is a valid DNS label), then its LAN IPv4
/// addresses. May look the name up (local, quick on Windows), so it's
/// called from the listener's own thread, not per request.
#[must_use]
pub fn local_names() -> Vec<String> {
    let host = host_label(&crate::computers::host_name());
    let mut addresses: Vec<Ipv4Addr> = crate::tunnel::net::lan_ipv4().into_iter().collect();
    if let Some(host) = &host {
        if let Ok(found) = (host.as_str(), 0).to_socket_addrs() {
            addresses.extend(found.filter_map(|a| match a.ip() {
                IpAddr::V4(ip) => Some(ip),
                IpAddr::V6(_) => None,
            }));
        }
    }
    names_for(host.as_deref(), &addresses)
}

/// The DNS label in a PC's name, in lower case: `gaming-pc` for
/// `Gaming-PC.example.com`, or none if it can't be one.
fn host_label(name: &str) -> Option<String> {
    let label = name.split('.').next().unwrap_or_default();
    valid_label(label).then(|| label.to_ascii_lowercase())
}

/// The names for a PC called `host` with `addresses`: `host`,
/// `host.local`, then the usable addresses in order, each once.
#[must_use]
pub fn names_for(host: Option<&str>, addresses: &[Ipv4Addr]) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(host) = host.filter(|h| valid_label(h)) {
        names.push(host.to_ascii_lowercase());
        names.push(format!("{}.local", host.to_ascii_lowercase()));
    }
    let mut ips: Vec<Ipv4Addr> = addresses
        .iter()
        .copied()
        .filter(|ip| {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
        })
        .collect();
    ips.sort_unstable();
    ips.dedup();
    names.extend(ips.iter().map(Ipv4Addr::to_string));
    names
}

// =============================================================================
// Helpers
// =============================================================================

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

/// The day `secs` falls on, as `rcgen::date_time_ymd` takes it.
fn ymd(secs: u64) -> (i32, u8, u8) {
    let days = i64::try_from(secs / DAY).unwrap_or(0);
    let (year, month, day) = civil_from_days(days);
    (
        i32::try_from(year).unwrap_or(2026),
        u8::try_from(month).unwrap_or(1),
        u8::try_from(day).unwrap_or(1),
    )
}

/// A DNS label: 1-63 letters, digits and `-`, not starting or ending `-`.
fn valid_label(text: &str) -> bool {
    (1..=63).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !text.starts_with('-')
        && !text.ends_with('-')
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        names_for(Some("Gaming-PC"), &["192.168.1.20".parse().unwrap()])
    }

    #[test]
    fn names_are_the_host_and_usable_addresses() {
        let addresses: Vec<Ipv4Addr> = [
            "192.168.1.20",
            "127.0.0.1",
            "169.254.3.4",
            "10.0.0.5",
            "192.168.1.20",
        ]
        .iter()
        .map(|a| a.parse().unwrap())
        .collect();
        assert_eq!(
            names_for(Some("Gaming-PC"), &addresses),
            ["gaming-pc", "gaming-pc.local", "10.0.0.5", "192.168.1.20"]
        );
        assert_eq!(names_for(Some("bad name"), &[]), Vec::<String>::new());
        assert_eq!(names_for(None, &addresses[..1]), ["192.168.1.20"]);
    }

    #[test]
    fn the_host_is_the_first_label_of_the_pcs_name() {
        assert_eq!(host_label("Gaming-PC").as_deref(), Some("gaming-pc"));
        let full = host_label("den.example.com");
        assert_eq!(full.as_deref(), Some("den"));
        assert_eq!(host_label("This PC"), None);
        assert_eq!(host_label(""), None);
    }

    #[test]
    fn a_certificate_is_made_kept_and_reused() {
        let dir = std::env::temp_dir().join(format!("blueteeth-lan-cert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = SystemTime::now();

        let (first, made) = obtain(Some(&dir), &names(), now).unwrap();
        assert!(made);
        assert!(dir.join(FILE).is_file());
        assert_eq!(first.fingerprint().len(), 32 * 3 - 1);
        assert!(first.server_config().is_ok());
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(text.contains("192.168.1.20"));

        // The same names: the same certificate.
        let (again, made) = obtain(Some(&dir), &names(), now).unwrap();
        assert!(!made);
        assert_eq!(again.fingerprint(), first.fingerprint());
        // Fewer names: still fits.
        let (fewer, made) = obtain(Some(&dir), &names()[..1], now).unwrap();
        assert!(!made);
        assert_eq!(fewer.fingerprint(), first.fingerprint());

        // A new address: a new certificate, kept in place of the old.
        let mut moved = names();
        moved.push("10.0.0.9".into());
        let (new, made) = obtain(Some(&dir), &moved, now).unwrap();
        assert!(made);
        assert_ne!(new.fingerprint(), first.fingerprint());
        assert_eq!(
            Cert::load(&dir).unwrap().unwrap().fingerprint(),
            new.fingerprint()
        );

        // Near its end: a new one.
        let later = now + Duration::from_secs((VALID_DAYS - RENEW_DAYS + 1) * DAY);
        assert!(!new.fits(&moved, later));
        let (renewed, made) = obtain(Some(&dir), &moved, later).unwrap();
        assert!(made);
        assert_ne!(renewed.fingerprint(), new.fingerprint());

        // A damaged file is replaced.
        std::fs::write(dir.join(FILE), b"{not json").unwrap();
        let (_, made) = obtain(Some(&dir), &moved, now).unwrap();
        assert!(made);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_fingerprint_is_sha256_in_pairs() {
        let f = fingerprint(b"abc");
        assert!(f.starts_with("BA:78:16:BF:"));
        assert_eq!(f.split(':').count(), 32);
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(
            from_hex(&to_hex(&[0, 1, 0xab, 0xff])).unwrap(),
            [0, 1, 0xab, 0xff]
        );
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }
}
