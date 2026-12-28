//! TLS for the web side (wss and the admin panel) and for TURN over TLS.
//!
//! The certificate comes from files you provide (and is read again when they change, so a renewed certificate is picked up
//! without a restart), or, for trying things out, a self-signed one that apps will not trust.

use crate::config::TlsConfig;
use rustls::crypto::ring::sign::any_supported_type;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::SystemTime;
use tokio_rustls::TlsAcceptor;

/// The ALPN name of the ACME TLS challenge (RFC 8737).
pub const ACME_ALPN: &[u8] = b"acme-tls/1";

struct Resolver {
    current: RwLock<Arc<CertifiedKey>>,
    /// With ACME: the challenge certificates being offered right now, by name. Only a connection that asks for `acme-tls/1`
    /// ever gets one.
    acme: bool,
    challenges: RwLock<std::collections::HashMap<String, Arc<CertifiedKey>>>,
    cert_file: PathBuf,
    key_file: PathBuf,
    stamp: Mutex<Option<(SystemTime, SystemTime)>>,
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Resolver")
    }
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if self.acme && hello.alpn().is_some_and(|mut a| a.any(|p| p == ACME_ALPN)) {
            let name = hello.server_name().unwrap_or("").to_ascii_lowercase();
            return self
                .challenges
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&name)
                .cloned();
        }
        Some(
            self.current
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
    }
}

/// A certificate for `domain` made on the spot, served until the first real one arrives (nothing trusts it).
fn placeholder(domain: &str) -> Result<Arc<CertifiedKey>, String> {
    let made = rcgen::generate_simple_self_signed(vec![domain.to_owned()])
        .map_err(|e| format!("could not make a placeholder certificate: {e}"))?;
    let key = PrivateKeyDer::try_from(made.signing_key.serialize_der())
        .map_err(|e| format!("placeholder key: {e}"))?;
    let signing = any_supported_type(&key).map_err(|e| format!("placeholder key: {e}"))?;
    Ok(Arc::new(CertifiedKey::new(
        vec![made.cert.der().clone()],
        signing,
    )))
}

/// The certificate for the ACME TLS challenge (RFC 8737): self-signed for `domain`, with the proof (the SHA-256 of the key
/// authorization) in a critical extension.
pub fn challenge_cert(domain: &str, proof: &[u8]) -> Result<Arc<CertifiedKey>, String> {
    let mut params = rcgen::CertificateParams::new(vec![domain.to_owned()])
        .map_err(|e| format!("challenge certificate: {e}"))?;
    params
        .custom_extensions
        .push(rcgen::CustomExtension::new_acme_identifier(proof));
    let pair = rcgen::KeyPair::generate().map_err(|e| format!("challenge key: {e}"))?;
    let cert = params
        .self_signed(&pair)
        .map_err(|e| format!("challenge certificate: {e}"))?;
    let key =
        PrivateKeyDer::try_from(pair.serialize_der()).map_err(|e| format!("challenge key: {e}"))?;
    let signing = any_supported_type(&key).map_err(|e| format!("challenge key: {e}"))?;
    Ok(Arc::new(CertifiedKey::new(
        vec![cert.der().clone()],
        signing,
    )))
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub(crate) fn read_pair(cert_file: &Path, key_file: &Path) -> Result<Arc<CertifiedKey>, String> {
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_file)
        .map_err(|e| format!("could not read {}: {e}", cert_file.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("bad certificate in {}: {e}", cert_file.display()))?;
    if chain.is_empty() {
        return Err(format!("{} holds no certificate", cert_file.display()));
    }
    let key = PrivateKeyDer::from_pem_file(key_file)
        .map_err(|e| format!("could not read the private key {}: {e}", key_file.display()))?;
    let signing = any_supported_type(&key).map_err(|e| format!("unsupported private key: {e}"))?;
    let certified = CertifiedKey::new(chain, signing);
    // A renewal that wrote the certificate and the key at different moments must not be installed half-way.
    certified
        .keys_match()
        .map_err(|e| format!("the certificate and the private key do not belong together: {e}"))?;
    Ok(Arc::new(certified))
}

/// What the web side and TURN-over-TLS use to accept connections.
pub struct Tls {
    resolver: Arc<Resolver>,
    /// For HTTPS: speaks HTTP/1.1.
    pub https: TlsAcceptor,
    /// For TURN over TLS.
    pub turn: TlsAcceptor,
    /// The certificate chain served now (DER), mostly so tests and `doctor` can show what is being offered.
    pub self_signed: bool,
}

impl std::fmt::Debug for Tls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tls")
    }
}

impl Tls {
    /// Loads the certificate named in `cfg`, or makes (and keeps in `data_dir/tls`) a self-signed one.
    pub fn load(cfg: &TlsConfig, data_dir: &Path, public_ip: &str) -> Result<Arc<Self>, String> {
        let (cert_file, key_file, self_signed) = if cfg.acme {
            // The certificate the ACME task keeps in `tls/`; until the first one is issued, a placeholder is served (it is
            // never written to those files, so the first real one is noticed as a change).
            let dir = data_dir.join("tls");
            crate::fsutil::create_private_dir(&dir)?;
            (dir.join("acme.crt"), dir.join("acme.key"), false)
        } else if cfg.cert_file.is_empty() {
            if !cfg.self_signed {
                return Err("TLS needs tls.cert_file and tls.key_file (or tls.self_signed = true to try things out)".into());
            }
            let dir = data_dir.join("tls");
            let (c, k) = (dir.join("selfsigned.crt"), dir.join("selfsigned.key"));
            if !c.exists() || !k.exists() {
                crate::fsutil::create_private_dir(&dir)?;
                let mut names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
                for n in [cfg.domain.as_str(), public_ip] {
                    if !n.is_empty() && !names.iter().any(|x| x == n) {
                        names.push(n.to_owned());
                    }
                }
                let made = rcgen::generate_simple_self_signed(names)
                    .map_err(|e| format!("could not make a certificate: {e}"))?;
                // The key first, private from its first byte; the certificate (public) after it.
                crate::fsutil::write_private_atomic(
                    &k,
                    made.signing_key.serialize_pem().as_bytes(),
                )?;
                crate::fsutil::write_private_atomic(&c, made.cert.pem().as_bytes())?;
            }
            (c, k, true)
        } else {
            (
                PathBuf::from(&cfg.cert_file),
                PathBuf::from(&cfg.key_file),
                false,
            )
        };
        let current = match read_pair(&cert_file, &key_file) {
            Ok(pair) => pair,
            Err(e) if !cfg.acme => return Err(e),
            Err(e) => {
                // ACME: nothing issued yet, or a pair that does not load (a renewal cut short between the key and the
                // certificate). Serve the placeholder and put the certificate aside, so the ACME task issues a new one at
                // once instead of the server refusing to start.
                if cert_file.exists() {
                    let aside = cert_file.with_extension("crt.bad");
                    eprintln!(
                        "privcord-server: {e}; moving it to {} and getting a new certificate",
                        aside.display()
                    );
                    if let Err(e) = std::fs::rename(&cert_file, &aside) {
                        eprintln!(
                            "privcord-server: could not move {}: {e}",
                            cert_file.display()
                        );
                    }
                }
                placeholder(&cfg.domain)?
            }
        };
        let resolver = Arc::new(Resolver {
            current: RwLock::new(current),
            acme: cfg.acme,
            challenges: RwLock::new(std::collections::HashMap::new()),
            stamp: Mutex::new(modified(&cert_file).zip(modified(&key_file))),
            cert_file,
            key_file,
        });
        let build = |alpn: Vec<Vec<u8>>| -> Result<TlsAcceptor, String> {
            let mut c =
                rustls::ServerConfig::builder_with_provider(Arc::new(crate::tls::ring_provider()))
                    .with_safe_default_protocol_versions()
                    .map_err(|e| format!("TLS setup: {e}"))?
                    .with_no_client_auth()
                    .with_cert_resolver(resolver.clone());
            c.alpn_protocols = alpn;
            Ok(TlsAcceptor::from(Arc::new(c)))
        };
        Ok(Arc::new(Self {
            https: build(if cfg.acme {
                vec![b"http/1.1".to_vec(), ACME_ALPN.to_vec()]
            } else {
                vec![b"http/1.1".to_vec()]
            })?,
            turn: build(vec![b"stun.turn".to_vec(), b"stun.nat-discovery".to_vec()])?,
            resolver,
            self_signed,
        }))
    }

    /// Reads the certificate files again if they changed. A bad new file leaves the old certificate in place.
    pub fn reload_if_changed(&self) -> Result<bool, String> {
        let now = modified(&self.resolver.cert_file).zip(modified(&self.resolver.key_file));
        let mut stamp = self
            .resolver
            .stamp
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if now == *stamp {
            return Ok(false);
        }
        let fresh = read_pair(&self.resolver.cert_file, &self.resolver.key_file)?;
        *self
            .resolver
            .current
            .write()
            .unwrap_or_else(PoisonError::into_inner) = fresh;
        *stamp = now;
        Ok(true)
    }

    /// Where the ACME task keeps the certificate and its key.
    pub fn acme_files(&self) -> (PathBuf, PathBuf) {
        (
            self.resolver.cert_file.clone(),
            self.resolver.key_file.clone(),
        )
    }

    /// Offers `key` to a connection that asks for the ACME challenge for `domain`.
    pub fn set_challenge(&self, domain: &str, key: Arc<CertifiedKey>) {
        self.resolver
            .challenges
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(domain.to_ascii_lowercase(), key);
    }

    pub fn clear_challenges(&self) {
        self.resolver
            .challenges
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// The first certificate being served, DER (for a client that wants to trust it, as the tests do).
    pub fn leaf_der(&self) -> Vec<u8> {
        self.resolver
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .cert
            .first()
            .map(|c| c.as_ref().to_vec())
            .unwrap_or_default()
    }
}

/// A listener for `axum::serve` that completes the TLS handshake before handing a connection over. Handshakes run in their
/// own tasks, with a time limit and a cap on how many may be under way, so a slow or hostile client cannot hold up the rest.
type TlsStream = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
type Handshake = (std::net::SocketAddr, std::net::IpAddr, Option<TlsStream>);

pub struct TlsListener {
    listener: tokio::net::TcpListener,
    acceptor: TlsAcceptor,
    handshakes: tokio::task::JoinSet<Handshake>,
    per_ip: std::collections::HashMap<std::net::IpAddr, usize>,
}

impl std::fmt::Debug for TlsListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TlsListener")
    }
}

impl TlsListener {
    pub fn new(listener: tokio::net::TcpListener, acceptor: TlsAcceptor) -> std::io::Result<Self> {
        Ok(Self {
            listener,
            acceptor,
            handshakes: tokio::task::JoinSet::new(),
            per_ip: Default::default(),
        })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                accepted = self.listener.accept(), if self.handshakes.len() < 512 => {
                    let Ok((tcp, peer)) = accepted else {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        continue;
                    };
                    let _ = tcp.set_nodelay(true);
                    let group = crate::net::ip_group(peer.ip());
                    let count = self.per_ip.entry(group).or_default();
                    if *count >= 16 {
                        continue;
                    }
                    *count += 1;
                    let acceptor = self.acceptor.clone();
                    self.handshakes.spawn(async move {
                        let stream = tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            acceptor.accept(tcp),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok);
                        (peer, group, stream)
                    });
                }
                Some(Ok((peer, group, stream))) = self.handshakes.join_next(), if !self.handshakes.is_empty() => {
                    if let Some(count) = self.per_ip.get_mut(&group) {
                        *count -= 1;
                        if *count == 0 {
                            self.per_ip.remove(&group);
                        }
                    }
                    if let Some(stream) = stream {
                        if stream.get_ref().1.alpn_protocol() != Some(ACME_ALPN) {
                            return (stream, peer);
                        }
                    }
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// The ring crypto provider. rustls 0.23.48 deprecates it in favour of aws-lc-rs (post-quantum key exchange), which needs a
/// C toolchain; this server is built for small machines, so ring stays until that is worth the cost.
#[allow(deprecated)]
pub(crate) fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn client_for(der: Vec<u8>) -> tokio_rustls::TlsConnector {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(der)).unwrap();
        let c = rustls::ClientConfig::builder_with_provider(Arc::new(crate::tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(c))
    }

    async fn exchange(tls: &Tls, connector: &tokio_rustls::TlsConnector) -> String {
        let (a, b) = tokio::io::duplex(8192);
        let acceptor = tls.https.clone();
        let server = tokio::spawn(async move {
            let mut s = acceptor.accept(b).await.unwrap();
            s.write_all(b"hello").await.unwrap();
            s.shutdown().await.unwrap();
        });
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let mut c = connector.connect(name, a).await.unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        server.await.unwrap();
        out
    }

    #[tokio::test]
    async fn a_self_signed_certificate_is_made_kept_and_served() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = TlsConfig {
            self_signed: true,
            ..TlsConfig::default()
        };
        let tls = Tls::load(&cfg, dir.path(), "").unwrap();
        assert!(tls.self_signed);
        assert_eq!(exchange(&tls, &client_for(tls.leaf_der())).await, "hello");
        // the same certificate is used after a restart, so a client that pinned it keeps working
        let again = Tls::load(&cfg, dir.path(), "").unwrap();
        assert_eq!(again.leaf_der(), tls.leaf_der());
        // a client that does not trust it is refused
        let stranger = Tls::load(&cfg, tempfile::tempdir().unwrap().path(), "").unwrap();
        let (a, b) = tokio::io::duplex(8192);
        let acceptor = tls.https.clone();
        tokio::spawn(async move {
            let _ = acceptor.accept(b).await;
        });
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        assert!(client_for(stranger.leaf_der())
            .connect(name, a)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_renewed_certificate_is_picked_up_and_a_broken_one_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = TlsConfig {
            self_signed: true,
            ..TlsConfig::default()
        };
        let tls = Tls::load(&cfg, dir.path(), "").unwrap();
        let old = tls.leaf_der();
        assert!(!tls.reload_if_changed().unwrap(), "nothing changed yet");
        // renew: write a new pair over the files
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let (c, k) = (
            dir.path().join("tls/selfsigned.crt"),
            dir.path().join("tls/selfsigned.key"),
        );
        std::thread::sleep(std::time::Duration::from_millis(1100)); // file times can be coarse
        std::fs::write(&c, made.cert.pem()).unwrap();
        std::fs::write(&k, made.signing_key.serialize_pem()).unwrap();
        assert!(tls.reload_if_changed().unwrap());
        assert_ne!(tls.leaf_der(), old);
        assert_eq!(exchange(&tls, &client_for(tls.leaf_der())).await, "hello");
        // a broken file: an error, and the working certificate stays
        let good = tls.leaf_der();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&c, "not a certificate").unwrap();
        assert!(tls.reload_if_changed().is_err());
        assert_eq!(tls.leaf_der(), good);
    }

    #[test]
    fn missing_files_are_explained() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = TlsConfig {
            cert_file: "/nonexistent/c.pem".into(),
            key_file: "/nonexistent/k.pem".into(),
            ..TlsConfig::default()
        };
        let e = Tls::load(&cfg, dir.path(), "").unwrap_err();
        assert!(e.contains("could not read"), "{e}");
        assert!(Tls::load(&TlsConfig::default(), dir.path(), "")
            .unwrap_err()
            .contains("tls.cert_file"));
    }
}
