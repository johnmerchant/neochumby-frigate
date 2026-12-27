//! TLS to Frigate, for ureq: rustls, with a say in which certificate is
//! accepted.
//!
//! Frigate makes itself a certificate that nobody signed, so checking it
//! against public authorities alone would refuse most servers, and ureq
//! offers only to check nothing instead. Here the settings can add an
//! authority of the owner's (`ca`), or name the one certificate to accept
//! by its SHA-256 (`certificate`). There is no way to accept any.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme, StreamOwned};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport, TransportAdapter,
};

fn sha256(b: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, b).as_ref());
    out
}

#[derive(Debug)]
struct Check {
    /// The public authorities and the owner's.
    known: Arc<WebPkiServerVerifier>,
    /// The one certificate to accept, instead.
    only: Option<[u8; 32]>,
}

impl ServerCertVerifier for Check {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let sum = sha256(cert);
        let checked = match self.only {
            Some(only) if only == sum => Ok(ServerCertVerified::assertion()),
            Some(_) => Err(rustls::CertificateError::ApplicationVerificationFailure.into()),
            None => self.known.verify_server_cert(cert, intermediates, name, ocsp, now),
        };
        checked.inspect_err(|e| {
            let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
            eprintln!(
                "neochumby-frigate: Frigate's certificate isn't trusted ({e}). If this is its SHA-256 (compare it on \
                 Frigate's own machine), set certificate={hex}"
            );
        })
    }

    // Whichever way the certificate was accepted, the server has to prove
    // that it holds its key.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.known.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.known.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.known.supported_verify_schemes()
    }
}

/// Wraps ureq's connection in TLS when the address is https.
pub struct Tls(Arc<ClientConfig>);

impl Tls {
    pub fn new(ca: Option<&Path>, only: Option<[u8; 32]>) -> io::Result<Tls> {
        // ring has no post-quantum key exchange, which is why rustls calls
        // this deprecated. neochumby-proto has one to add to it (pq.rs), in
        // the release after 0.0.3.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        if let Some(ca) = ca {
            let mut any = false;
            for cert in CertificateDer::pem_file_iter(ca).map_err(io::Error::other)? {
                roots.add(cert.map_err(io::Error::other)?).map_err(io::Error::other)?;
                any = true;
            }
            if !any {
                return Err(io::Error::other("no certificate in it"));
            }
        }
        let known = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
            .build()
            .map_err(io::Error::other)?;
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Check { known, only }))
            .with_no_client_auth();
        Ok(Tls(Arc::new(config)))
    }
}

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tls")
    }
}

/// What rustls said, if an I/O error is it: ureq has a variant for it only
/// with its own TLS.
fn error(e: io::Error) -> ureq::Error {
    match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(e) => ureq::Error::Other(Box::new(e.clone())),
        None => ureq::Error::from(e),
    }
}

/// Whether `e` is a certificate this refused.
pub fn is_certificate(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::Other(e) => {
            matches!(e.downcast_ref::<rustls::Error>(), Some(rustls::Error::InvalidCertificate(_)))
        }
        _ => false,
    }
}

impl<In: Transport> Connector<In> for Tls {
    type Out = Either<In, Secured>;

    fn connect(&self, details: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else { return Ok(None) };
        if !details.needs_tls() {
            return Ok(Some(Either::A(transport)));
        }
        let host = details.uri.host().unwrap_or_default();
        let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let name = ServerName::try_from(host.to_string()).map_err(|_| ureq::Error::BadUri(host.into()))?;
        let mut conn = ClientConnection::new(self.0.clone(), name).map_err(|e| ureq::Error::Other(Box::new(e)))?;
        let mut sock = TransportAdapter::new(transport.boxed(), details.current_time.clone());
        sock.set_timeout(details.timeout);
        conn.complete_io(&mut sock).map_err(error)?;
        let buffers = LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size());
        Ok(Some(Either::B(Secured { buffers, stream: StreamOwned::new(conn, sock) })))
    }
}

/// A TLS connection, as ureq reads and writes one.
pub struct Secured {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for Secured {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secured")
    }
}

impl Transport for Secured {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        self.stream.write_all(&self.buffers.output()[..amount]).map_err(error)?;
        // rustls may hold on to what it couldn't send: flushing sends it, or
        // fails as that did.
        self.stream.flush().map_err(error)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let n = self.stream.read(self.buffers.input_append_buf()).map_err(error)?;
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}
