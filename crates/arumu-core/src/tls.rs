//! The encryption of a connection to PostgreSQL (MySQL has its own, in `mysql_async`).

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme,
};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::{ConnectionConfig, Error, Result, SslMode};

/// Takes any certificate: the connection is encrypted, whoever is at the other end.
#[derive(Debug)]
struct AcceptAny(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The connector for `config`, or `None` where nothing is encrypted.
pub fn connector(config: &ConnectionConfig) -> Result<Option<MakeRustlsConnect>> {
    let invalid = |e: TlsError| Error::Invalid(format!("TLS: {e}"));
    // The one that `ring` offers has no post-quantum key exchange, which servers do not need yet.
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(invalid)?;
    let tls = match config.ssl {
        SslMode::Off => return Ok(None),
        SslMode::Encrypted => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
            .with_no_client_auth(),
        SslMode::Verified => {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            if !config.ssl_ca.trim().is_empty() {
                let certificates = CertificateDer::pem_file_iter(config.ssl_ca.trim())
                    .map_err(|e| Error::Invalid(format!("{}: {e}", config.ssl_ca)))?;
                for certificate in certificates {
                    let certificate = certificate
                        .map_err(|e| Error::Invalid(format!("{}: {e}", config.ssl_ca)))?;
                    roots.add(certificate).map_err(invalid)?;
                }
            }
            builder.with_root_certificates(roots).with_no_client_auth()
        }
    };
    Ok(Some(MakeRustlsConnect::new(tls)))
}
