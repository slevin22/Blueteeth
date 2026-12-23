//! TLS to servers the owner names (an LDAP directory, an MQTT broker): this
//! crate's rustls with `aws-lc-rs`, the server's certificate always checked.

use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

/// TLS settings that trust the certificates in the PEM file `ca_file`, or
/// the system's when it's empty.
///
/// # Errors
/// Why not, as people read it.
pub fn config(ca_file: &str) -> Result<rustls::ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    let ca_file = ca_file.trim();
    if ca_file.is_empty() {
        for cert in rustls_native_certs::load_native_certs().certs {
            let _ = roots.add(cert); // some system certificates don't parse
        }
        if roots.is_empty() {
            return Err("no trusted certificates on this computer; set a CA file".into());
        }
    } else {
        let certs = CertificateDer::pem_file_iter(ca_file)
            .map_err(|e| format!("can't read the CA file {ca_file}: {e}"))?;
        for cert in certs {
            let cert = cert.map_err(|e| format!("the CA file {ca_file} isn't PEM: {e}"))?;
            roots
                .add(cert)
                .map_err(|e| format!("a certificate in {ca_file} can't be used: {e}"))?;
        }
        if roots.is_empty() {
            return Err(format!("no certificate in {ca_file}"));
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn a_ca_file_must_be_there_and_hold_a_certificate() {
        let missing = config("Z:/no/such/ca.pem").unwrap_err();
        assert!(missing.starts_with("can't read the CA file"), "{missing}");
        let empty = std::env::temp_dir().join(format!("blueteeth-no-ca-{}", std::process::id()));
        std::fs::write(&empty, b"").unwrap();
        let none = config(empty.to_str().unwrap()).unwrap_err();
        assert!(none.starts_with("no certificate in"), "{none}");
        let _ = std::fs::remove_file(&empty);
    }
}
