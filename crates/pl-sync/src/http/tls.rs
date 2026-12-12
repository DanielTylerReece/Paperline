// SPDX-License-Identifier: AGPL-3.0-or-later
//! rustls configuration shared by HTTPS (reqwest) and the websocket (tokio-tungstenite): system
//! roots plus an optional user CA (spec §6.1 step 7). Certificates are verified by rustls' own
//! WebPKI verifier, unchanged; the wrapper only remembers the SHA-256 of a leaf it rejected so the
//! UI can show "The server's certificate is not trusted" with its fingerprint (spec §13.1).

use std::sync::{Arc, Mutex};

use pl_format::ids::FormatError;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::error::SyncError;

fn bad_ca(what: &'static str) -> SyncError {
    SyncError::Format(FormatError::Unsupported(what))
}

/// The crypto backend reqwest's rustls features compile in (step 1 records which).
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn fingerprint(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

fn parse_pem(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, SyncError> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<_, _>>()
        .map_err(|_| bad_ca("the CA file is not PEM"))?;
    if certs.is_empty() {
        return Err(bad_ca("the CA file holds no certificate"));
    }
    Ok(certs)
}

/// Adds every certificate of a user CA file to `roots` and returns them in file order. A PEM block whose bytes
/// are not a certificate rustls can anchor on is refused here, so `validate_ca_pem` never shows a fingerprint for
/// a file `Http::new` would then refuse.
fn add_user_ca(
    roots: &mut rustls::RootCertStore,
    pem: &[u8],
) -> Result<Vec<CertificateDer<'static>>, SyncError> {
    let certs = parse_pem(pem)?;
    for cert in &certs {
        roots
            .add(cert.clone())
            .map_err(|_| bad_ca("the CA certificate cannot be used as a trust anchor"))?;
    }
    Ok(certs)
}

/// SHA-256 (lowercase hex) of the first certificate of `pem`, after checking every certificate in it the way
/// [`client_configs`] does.
pub(super) fn first_fingerprint(pem: &[u8]) -> Result<String, SyncError> {
    add_user_ca(&mut rustls::RootCertStore::empty(), pem)?
        .first()
        .map(|cert| fingerprint(cert.as_ref()))
        .ok_or(bad_ca("the CA file holds no certificate"))
}

/// `(https, websocket)` configs: identical trust, ALPN `h2, http/1.1` and `http/1.1` respectively.
pub(super) fn client_configs(
    extra_ca_pem: Option<&[u8]>,
    failure: Arc<Mutex<Option<String>>>,
) -> Result<(rustls::ClientConfig, rustls::ClientConfig), SyncError> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    if let Some(pem) = extra_ca_pem {
        add_user_ca(&mut roots, pem)?;
    }
    let provider = provider();
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|_| bad_ca("no trusted certificates are available"))?;
    let verifier = Arc::new(RecordingVerifier { inner, failure });
    let base = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| bad_ca("TLS protocol versions"))?
        // `dangerous()` is only rustls' name for "custom verifier"; ours delegates to WebPKI.
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let mut https = base.clone();
    https.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let mut ws = base;
    ws.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((https, ws))
}

#[derive(Debug)]
struct RecordingVerifier {
    inner: Arc<WebPkiServerVerifier>,
    failure: Arc<Mutex<Option<String>>>,
}

impl ServerCertVerifier for RecordingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verdict = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        if verdict.is_err()
            && let Ok(mut slot) = self.failure.lock()
        {
            *slot = Some(fingerprint(end_entity.as_ref()));
        }
        verdict
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}
