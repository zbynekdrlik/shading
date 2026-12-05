//! Test certificates (shading#41, from fohmixer-hub): a test CA and leaf certificates it signs.

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};

/// A test CA.
pub struct TestCa {
    pub pem: String,
    issuer: Issuer<'static, KeyPair>,
}

impl TestCa {
    #[allow(clippy::new_without_default)] // test support: a new CA each time
    pub fn new() -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(DnType::CommonName, "bkshading test CA");
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let key = KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        Self {
            pem: cert.pem(),
            issuer: Issuer::new(params, key),
        }
    }

    /// A leaf for `names` valid from `not_before` to `not_after` (Unix
    /// seconds): its chain PEM and its key PEM.
    pub fn leaf(&self, names: &[&str], not_before: i64, not_after: i64) -> (String, String) {
        let mut params =
            CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
                .unwrap();
        params.not_before = time::OffsetDateTime::from_unix_timestamp(not_before).unwrap();
        params.not_after = time::OffsetDateTime::from_unix_timestamp(not_after).unwrap();
        let key = KeyPair::generate().unwrap();
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        (cert.pem(), key.serialize_pem())
    }

    /// Signs a CSR (DER) as a CA would: the certificate's PEM when the
    /// CSR is well formed and asks for exactly `name`.
    pub fn sign_csr(&self, der: &[u8], name: &str) -> Result<String, String> {
        let csr = rcgen::CertificateSigningRequestParams::from_der(&der.into())
            .map_err(|e| format!("bad CSR: {e}"))?;
        let names: Vec<String> = csr
            .params
            .subject_alt_names
            .iter()
            .map(|san| match san {
                rcgen::SanType::DnsName(dns) => dns.as_str().to_string(),
                other => format!("{other:?}"),
            })
            .collect();
        if names != [name] {
            return Err(format!("the CSR asks for {names:?}, not {name}"));
        }
        let cert = csr.signed_by(&self.issuer).map_err(|e| e.to_string())?;
        Ok(cert.pem())
    }
}

/// A TLS handshake with `addr` for `name` (SNI) that trusts only the CA
/// `ca_pem`: what the certificate the server presents covers and until
/// when, or why the handshake failed (a certificate of another CA or of
/// another name, none).
pub async fn handshake(
    addr: std::net::SocketAddr,
    name: &str,
    ca_pem: &str,
) -> Result<super::CertInfo, String> {
    handshake_sni(addr, name, ca_pem, true).await
}

/// [`handshake`], with the SNI extension sent or not (`name` is still
/// the name the certificate must cover).
pub async fn handshake_sni(
    addr: std::net::SocketAddr,
    name: &str,
    ca_pem: &str,
    sni: bool,
) -> Result<super::CertInfo, String> {
    let stream = connect(addr, name, ca_pem, sni).await?;
    let leaf = stream.get_ref().1.peer_certificates().unwrap()[0].clone();
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &leaf)
    );
    super::cert_info(&pem)
}

/// A TLS connection to `addr` for `name` (SNI when `sni`) that trusts
/// only the CA `ca_pem`, once its handshake is done.
pub async fn connect(
    addr: std::net::SocketAddr,
    name: &str,
    ca_pem: &str,
    sni: bool,
) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, String> {
    use rustls::pki_types::pem::PemObject as _;
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from_pem_slice(ca_pem.as_bytes()).unwrap())
        .unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.enable_sni = sni;
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| e.to_string())?;
    let server = rustls::pki_types::ServerName::try_from(name.to_string()).unwrap();
    tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
        .connect(server, tcp)
        .await
        .map_err(|e| e.to_string())
}
