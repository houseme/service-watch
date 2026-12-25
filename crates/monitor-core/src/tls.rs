//! Explicit, endpoint-local trust and identity. No global TLS provider or trust store changes.
use serde::{Deserialize, Serialize};
#[cfg(any(feature = "tls-server", feature = "tls-client"))]
use std::path::Path;
use std::path::PathBuf;

/// Preserve the difference between an untrusted peer and a negative health verdict.
/// Hyper can wrap the TLS cause in nested io::Errors.
#[cfg(any(feature = "probe-http", feature = "server"))]
pub(crate) fn handshake_failed(err: &reqwest::Error) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(cause) = current {
        if cause.is::<rustls::Error>() {
            return true;
        }
        current = match cause.downcast_ref::<std::io::Error>() {
            Some(io) => io.get_ref().map(|e| e as &dyn std::error::Error),
            None => cause.source(),
        };
    }
    false
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientTls {
    pub ca_cert: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
}

impl ClientTls {
    pub fn validate(&self, url: &url::Url) -> Result<(), String> {
        if url.scheme() != "https" {
            return Err("TLS settings require an https:// URL".into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("do not include credentials in TLS URLs".into());
        }
        if self.client_cert.is_some() != self.client_key.is_some() {
            return Err("client_cert and client_key must be paired".into());
        }
        if self.ca_cert.is_none() && self.client_cert.is_none() {
            return Err("empty TLS settings: provide ca_cert or a client identity".into());
        }
        if [&self.ca_cert, &self.client_cert, &self.client_key]
            .into_iter()
            .flatten()
            .any(|p| p.as_os_str().is_empty())
        {
            return Err("TLS paths cannot be empty".into());
        }
        Ok(())
    }
    /// Restrict the destination to HTTPS. Credentials must not follow a redirect.
    #[cfg(feature = "tls-client")]
    pub fn client(
        &self,
        url: &url::Url,
        base: reqwest::ClientBuilder,
    ) -> Result<reqwest::Client, String> {
        self.validate(url)?;
        let mut builder = base
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy();
        if let Some(path) = &self.ca_cert {
            let roots = certificates(path)?
                .iter()
                .map(|der| reqwest::Certificate::from_der(der))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| format!("invalid CA certificate ({})", path.display()))?;
            builder = builder.tls_certs_only(roots);
        }
        if let (Some(cert), Some(key)) = (&self.client_cert, &self.client_key) {
            let mut pem = read_pem(cert)?;
            let secret = read_pem(key)?;
            check_key_file(&secret, key)?;
            parse_certificates(&pem, cert)?;
            pem.push(b'\n');
            pem.extend_from_slice(&secret);
            builder = builder.identity(
                reqwest::Identity::from_pem(&pem).map_err(|_| "invalid client identity PEM")?,
            );
        }
        builder.build().map_err(|_| {
            "TLS client initialization failed: check CA trust and matching certificate/key".into()
        })
    }
}

#[cfg(any(feature = "tls-client", feature = "tls-server"))]
fn read_pem(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

#[cfg(any(feature = "tls-client", feature = "tls-server"))]
fn certificates(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let pem = read_pem(path)?;
    parse_certificates(&pem, path)
}

#[cfg(any(feature = "tls-client", feature = "tls-server"))]
fn parse_certificates(mut pem: &[u8], path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let mut chain = vec![];
    for item in rustls_pemfile::read_all(&mut pem) {
        match item {
            Ok(rustls_pemfile::Item::X509Certificate(cert)) => chain.push(cert.to_vec()),
            _ => return Err(format!("invalid certificate file ({})", path.display())),
        }
    }
    if chain.is_empty() {
        return Err(format!("no certificate in {}", path.display()));
    }
    Ok(chain)
}

#[cfg(any(feature = "tls-client", feature = "tls-server"))]
fn check_key_file(pem: &[u8], path: &Path) -> Result<(), String> {
    use rustls_pemfile::Item;
    let mut reader = pem;
    let mut items = rustls_pemfile::read_all(&mut reader);
    if matches!(
        items.next(),
        Some(Ok(Item::Pkcs1Key(_) | Item::Pkcs8Key(_) | Item::Sec1Key(_)))
    ) && items.next().is_none()
    {
        return Ok(());
    }
    Err(format!("expected one PEM private key ({})", path.display()))
}

#[cfg(feature = "tls-server")]
pub(crate) use axum_server::tls_rustls::RustlsConfig;

#[cfg(feature = "tls-server")]
fn provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
}

#[cfg(feature = "tls-server")]
fn trust_roots(path: &Path) -> Result<rustls::RootCertStore, String> {
    let mut roots = rustls::RootCertStore::empty();
    for der in certificates(path)? {
        roots
            .add(der.into())
            .map_err(|_| format!("invalid CA certificate ({})", path.display()))?;
    }
    Ok(roots)
}

#[cfg(feature = "tls-server")]
fn private_key(path: &Path) -> Result<rustls::pki_types::PrivateKeyDer<'static>, String> {
    let secret = read_pem(path)?;
    check_key_file(&secret, path)?;
    rustls_pemfile::private_key(&mut secret.as_slice())
        .ok()
        .flatten()
        .ok_or_else(|| "invalid private key".into())
}

#[cfg(feature = "postgres")]
pub(crate) fn postgres(
    settings: &ClientTls,
    direct: bool,
) -> Result<tokio_postgres_rustls::MakeRustlsConnect, String> {
    let ca = settings
        .ca_cert
        .as_deref()
        .ok_or("postgres_tls requires ca_cert")?;
    let builder = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|_| "unsupported TLS protocol versions")?
        .with_root_certificates(trust_roots(ca)?);
    let mut config = match (&settings.client_cert, &settings.client_key) {
        (None, None) => builder.with_no_client_auth(),
        (Some(cert), Some(key)) => {
            let chain = certificates(cert)?.into_iter().map(Into::into).collect();
            builder
                .with_client_auth_cert(chain, private_key(key)?)
                .map_err(|_| "invalid postgres client identity")?
        }
        _ => return Err("postgres_tls client_cert and client_key must be paired".into()),
    };
    if direct {
        config.alpn_protocols = vec![b"postgresql".to_vec()];
    }
    Ok(tokio_postgres_rustls::MakeRustlsConnect::new(config))
}

#[cfg(feature = "tls-server")]
pub fn server_config(
    cert: Option<&Path>,
    key: Option<&Path>,
    ca: Option<&Path>,
) -> crate::error::Result<Option<RustlsConfig>> {
    use crate::error::CoreError;
    use std::sync::Arc;
    let (cert, key) = match (cert, key, ca) {
        (None, None, None) => return Ok(None),
        (Some(cert), Some(key), _) => (cert, key),
        _ => {
            return Err(CoreError::Config(
                "tls_cert and tls_key must be paired, client_ca_cert requires both".into(),
            ));
        }
    };
    let config_error = |s: String| CoreError::Control(format!("control tls load failed: {s}"));
    let provider = provider();
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|_| config_error("unsupported TLS protocol versions".into()))?;
    let builder = if let Some(path) = ca {
        let roots = trust_roots(path).map_err(config_error)?;
        let verifier =
            rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .map_err(|_| {
                    config_error("cannot initialize client certificate verifier".into())
                })?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    let chain = certificates(cert)
        .map_err(config_error)?
        .into_iter()
        .map(Into::into)
        .collect();
    let private = private_key(key).map_err(config_error)?;
    let mut config = builder.with_single_cert(chain, private).map_err(|_| {
        config_error(format!(
            "invalid certificate or mismatched key ({})",
            cert.display()
        ))
    })?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Some(RustlsConfig::from_config(Arc::new(config))))
}

#[cfg(any(feature = "control-http", feature = "server", feature = "updater"))]
pub(crate) async fn serve(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    tls: Option<RustlsConfig>,
) -> std::io::Result<()> {
    match tls {
        None => axum::serve(listener, app).await,
        Some(tls) => {
            axum_server::from_tcp_rustls(listener.into_std()?, tls)?
                .serve(app.into_make_service())
                .await
        }
    }
}

/// Build only explicitly configured clients at startup or before a topology swap.
/// The default probe client keeps its lazy initialization and retry behavior.
#[derive(Default)]
pub(crate) struct AgentClients {
    #[cfg(feature = "http-client")]
    clients: std::collections::HashMap<ClientTls, reqwest::Client>,
}

impl AgentClients {
    pub(crate) fn prepare(
        cfg: &crate::config::Config,
        topology_only: bool,
    ) -> crate::error::Result<Self> {
        #[cfg(feature = "http-client")]
        {
            let mut pool = Self::default();
            cfg.visit_tls(topology_only, |tls, url| {
                tls.validate(url)?;
                if !pool.clients.contains_key(tls) {
                    pool.clients
                        .insert(tls.clone(), tls.client(url, reqwest::Client::builder())?);
                }
                Ok(())
            })
            .map_err(crate::error::CoreError::Config)?;
            Ok(pool)
        }
        #[cfg(not(feature = "http-client"))]
        {
            cfg.visit_tls(topology_only, |_, _| Err("http-client disabled".into()))
                .map_err(crate::error::CoreError::Config)?;
            Ok(Self::default())
        }
    }
    #[cfg(feature = "http-client")]
    pub(crate) fn get(&self, tls: &Option<ClientTls>) -> Option<reqwest::Client> {
        tls.as_ref().map(|key| self.clients[key].clone())
    }
}
