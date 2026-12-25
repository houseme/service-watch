//! Local Agent installer with a same-filesystem rollback transaction.
mod package;
mod service;

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url};
use semver::Version;
use serde::Deserialize;
use service::{Local, Service};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    agent: PathBuf,
    agent_config: PathBuf,
    control: Url,
    control_tls: Option<crate::tls::ClientTls>,
    download_tls: Option<crate::tls::ClientTls>,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    client_ca_cert: Option<PathBuf>,
    token_env: Option<String>,
    source: package::Source,
    listen: Option<std::net::SocketAddr>,
    updater_token_env: Option<String>,
}

pub struct Updater {
    tls: Option<crate::tls::RustlsConfig>,
    cfg: Config,
    token: Option<String>,
    downloads: Client,
    probes: Client,
}

fn credential(key: &str) -> Result<String> {
    std::env::var(key)
        .ok()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
        .context("missing or invalid token environment variable")
}

impl Updater {
    pub fn load(path: &Path) -> Result<Self> {
        let mut cfg: Config = toml::from_str(&fs::read_to_string(path)?)
            .map_err(|e| anyhow::anyhow!("invalid updater config: {}", e.message()))?;
        ensure!(
            cfg.agent.is_absolute()
                && cfg.agent_config.is_absolute()
                && cfg.agent.is_file()
                && !cfg.agent.is_symlink(),
            "expected absolute Agent and config paths and a regular executable"
        );
        cfg.agent = cfg.agent.canonicalize()?;
        ensure!(
            cfg.agent.file_name().and_then(|s| s.to_str())
                == Some(if cfg!(windows) {
                    "monitor-agent.exe"
                } else {
                    "monitor-agent"
                }),
            "unexpected Agent filename"
        );
        let url = &mut cfg.control;
        let local = match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            local
                && matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none(),
            "control must be a loopback origin"
        );
        url.set_path("/v1/overview");
        let token = cfg.token_env.as_deref().map(credential).transpose()?;
        let tls = crate::tls::server_config(
            cfg.tls_cert.as_deref(),
            cfg.tls_key.as_deref(),
            cfg.client_ca_cert.as_deref(),
        )?;
        ensure!(
            tls.is_none() || cfg.listen.is_some(),
            "updater listener TLS requires listen"
        );
        let downloads = Client::builder()
            .https_only(true)
            .user_agent(concat!("service-watch-updater/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(120));
        let downloads = if let Some(settings) = &cfg.download_tls {
            let url = match &cfg.source {
                package::Source::Direct { url, .. } | package::Source::Manifest { url } => url,
                package::Source::Github { .. } => {
                    bail!("download_tls requires a direct or manifest source")
                }
            };
            settings
                .client(url, downloads)
                .map_err(anyhow::Error::msg)?
        } else {
            downloads
                .redirect(reqwest::redirect::Policy::limited(5))
                .build()?
        };
        let probes = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
        let probes = if let Some(settings) = &cfg.control_tls {
            settings
                .client(&cfg.control, probes)
                .map_err(anyhow::Error::msg)?
        } else {
            probes.build()?
        };
        Ok(Self {
            tls,
            cfg,
            token,
            downloads,
            probes,
        })
    }
    fn local(&self) -> Local<'_> {
        Local {
            agent: &self.cfg.agent,
            endpoint: &self.cfg.control,
            token: self.token.as_deref(),
            client: &self.probes,
        }
    }
    fn lock(&self) -> Result<File> {
        let file = File::options()
            .write(true)
            .read(true)
            .create(true)
            .truncate(false)
            .open(self.cfg.agent.with_extension("upgrade.lock"))?;
        file.try_lock().context("another upgrade is running")?;
        Ok(file)
    }
    async fn resolve_release(&self) -> Result<package::Package> {
        let package = self.cfg.source.resolve(&self.downloads).await?;
        if self.cfg.download_tls.is_some()
            && let package::Source::Manifest { url } = &self.cfg.source
        {
            ensure!(
                package.url.origin() == url.origin(),
                "private manifest and package must use the same HTTPS origin"
            );
        }
        Ok(package)
    }
    pub async fn check(&self) -> Result<String> {
        let package = self.resolve_release().await?;
        Ok(format!(
            "installed={} available={}",
            binary_version(&self.cfg.agent).await?,
            package.version
        ))
    }
    pub async fn install(&self, requested: Option<&str>) -> Result<String> {
        let _lock = self.lock()?;
        let agent = &self.cfg.agent;
        let local = self.local();
        ensure!(
            !pending(agent).try_exists()?,
            "unfinished upgrade: run recover first"
        );
        let package = self.resolve_release().await?;
        if let Some(v) = requested {
            ensure!(
                v == package.version.to_string(),
                "requested version does not match release"
            )
        }
        let old = binary_version(agent).await?;
        if package.version == old {
            local.ready(&old).await?;
            return Ok(old.to_string());
        }
        ensure!(package.version > old, "downgrade refused");
        let staged = package
            .stage(&self.downloads, agent.parent().unwrap())
            .await?
            .into_temp_path();
        ensure!(
            binary_version(&staged).await? == package.version,
            "candidate version mismatch"
        );
        for binary in [agent.as_path(), staged.as_ref()] {
            let output = tokio::time::timeout(
                Duration::from_secs(10),
                tokio::process::Command::new(binary)
                    .arg("--state-format")
                    .kill_on_drop(true)
                    .output(),
            )
            .await??;
            ensure!(
                output.status.success()
                    && std::str::from_utf8(&output.stdout)?.trim()
                        == crate::recover::journal::STATE_FORMAT,
                "unconfirmed rollback compatibility; back up data and perform a supervised manual migration"
            );
            let check = tokio::process::Command::new(binary)
                .arg("--check-config")
                .arg(&self.cfg.agent_config)
                .kill_on_drop(true)
                .output();
            ensure!(
                tokio::time::timeout(Duration::from_secs(15), check)
                    .await??
                    .status
                    .success(),
                "Agent configuration must be accepted by both versions"
            );
        }
        local.ready(&old).await?;
        switch(&local, agent, staged, &old, &package.version).await?;
        Ok(package.version.to_string())
    }
    pub async fn recover(&self) -> Result<String> {
        let _lock = self.lock()?;
        let agent = &self.cfg.agent;
        if !pending(agent).try_exists()? {
            return Ok("no pending upgrade".into());
        }
        let old = verify_backup(agent)?;
        restore(&self.local(), agent, &old).await?;
        Ok(format!("restored {old}"))
    }

    pub async fn serve(mut self) -> Result<()> {
        use axum::{
            Json, Router,
            http::{HeaderMap, StatusCode},
            routing::post,
        };
        let listen = self.cfg.listen.context("serve requires listen")?;
        ensure!(
            listen.ip().is_loopback(),
            "updater only listens on loopback"
        );
        let key = credential(
            self.cfg
                .updater_token_env
                .as_deref()
                .context("serve requires updater_token_env")?,
        )?;
        ensure!(
            self.token.as_ref() != Some(&key),
            "use a distinct updater token"
        );
        let listener = tokio::net::TcpListener::bind(listen).await?;
        self.recover().await?;
        let tls = self.tls.take();
        let updater = Arc::new(self);
        let lookup = updater.clone();
        let read_key = key.clone();
        let latest = axum::routing::get(async move |headers: HeaderMap| {
            if !crate::control::authorize(
                Some(&read_key),
                headers.get("authorization").and_then(|h| h.to_str().ok()),
            ) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            lookup
                .resolve_release()
                .await
                .map(|p| p.version.to_string())
                .map_err(|_| StatusCode::BAD_GATEWAY)
        });
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            version: String,
        }
        let app = Router::new().route("/v1/release", latest).route(
            "/v1/upgrade",
            post(
                async move |headers: HeaderMap, Json(request): Json<Request>| {
                    let auth = headers.get("authorization").and_then(|h| h.to_str().ok());
                    if !crate::control::authorize(Some(&key), auth) {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    if Version::parse(&request.version).is_err() {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    // Client disconnect must not cancel a transaction during replacement.
                    match tokio::spawn(async move { updater.install(Some(&request.version)).await })
                        .await
                    {
                        Ok(Ok(version)) => Ok(version),
                        Ok(Err(e)) => {
                            eprintln!("upgrade failed: {e:#}");
                            Err(StatusCode::CONFLICT)
                        }
                        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
                    }
                },
            )
            .layer(axum::extract::DefaultBodyLimit::max(1024)),
        );
        crate::tls::serve(listener, app, tls).await?;
        Ok(())
    }
}

async fn binary_version(path: &Path) -> Result<Version> {
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new(path)
            .arg("--version")
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    ensure!(output.status.success(), "Agent version command failed");
    Ok(Version::parse(
        std::str::from_utf8(&output.stdout)?
            .trim()
            .strip_prefix("monitor-agent ")
            .context("not monitor-agent")?,
    )?)
}

// Publish the backup and its description together, before stopping the service.
// A loose file, incomplete staging directory or unrelated binary cannot trigger recovery.
#[derive(serde::Serialize, Deserialize)]
struct Pending {
    agent: PathBuf,
    old_version: String,
    old_sha256: String,
    new_sha256: String,
}
fn pending(agent: &Path) -> PathBuf {
    agent.with_extension("upgrade-pending")
}
fn backup(agent: &Path) -> PathBuf {
    pending(agent).join("previous")
}
fn file_hash(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut input = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(package::hex_digest(hash))
}
fn prepare(agent: &Path, staged: &Path, old: &Version) -> Result<()> {
    let dir = tempfile::tempdir_in(agent.parent().unwrap())?;
    let prev = dir.path().join("previous");
    fs::hard_link(agent, &prev).context("cannot create pending backup")?;
    let state = Pending {
        agent: agent.to_owned(),
        old_version: old.to_string(),
        old_sha256: file_hash(&prev)?,
        new_sha256: file_hash(staged)?,
    };
    let file = File::create_new(dir.path().join("transaction.json"))?;
    serde_json::to_writer(&file, &state)?;
    file.sync_all()?;
    // Windows can reject a directory rename while its transaction file is open.
    drop(file);
    sync_parent(&prev)?;
    ensure!(!pending(agent).try_exists()?, "unfinished transaction");
    fs::rename(dir.path(), pending(agent)).context("cannot publish upgrade transaction")?;
    sync_parent(agent)
}
fn verify_backup(agent: &Path) -> Result<Version> {
    let dir = pending(agent);
    let marker = dir.join("transaction.json");
    let prev = backup(agent);
    ensure!(
        !dir.is_symlink()
            && dir.is_dir()
            && !marker.is_symlink()
            && marker.is_file()
            && !prev.is_symlink()
            && prev.is_file(),
        "invalid upgrade transaction"
    );
    let record: Pending = serde_json::from_reader(File::open(marker)?)?;
    ensure!(
        record.agent == agent && file_hash(&prev)? == record.old_sha256,
        "upgrade backup mismatch"
    );
    let active = file_hash(agent)?;
    ensure!(
        active == record.old_sha256 || active == record.new_sha256,
        "installed Agent changed outside transaction"
    );
    Ok(Version::parse(&record.old_version)?)
}
fn sync_parent(_agent: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(_agent.parent().unwrap())?.sync_all()?;
    Ok(())
}
fn commit(agent: &Path) -> Result<()> {
    // Retire the whole transaction atomically. A crash during cleanup cannot
    // accidentally roll back an already verified installation.
    let trash = tempfile::tempdir_in(agent.parent().unwrap())?;
    fs::rename(pending(agent), trash.path().join("done"))?;
    sync_parent(agent)
}

async fn switch(
    service: &impl Service,
    agent: &Path,
    staged: tempfile::TempPath,
    old: &Version,
    new: &Version,
) -> Result<()> {
    let expected = service
        .identity()
        .await?
        .context("Agent service is not running")?;
    prepare(agent, &staged, old)?;
    if let Err(error) = service.stop(Some(expected)).await {
        // No replacement has happened. Never stop a different process on retry.
        if service.identity().await?.is_none() {
            service.start().await?;
        }
        service.ready(old).await?;
        commit(agent)?;
        return Err(error);
    }
    let result: Result<()> = async {
        staged.persist(agent).map_err(|e| e.error)?;
        sync_parent(agent)?;
        service.start().await?;
        service.ready(new).await
    }
    .await;
    if let Err(e) = result {
        restore(service, agent, old).await.with_context(|| {
            format!("upgrade failed ({e:#}); rollback incomplete, backup retained")
        })?;
        bail!("upgrade failed ({e:#}); rolled back to {old}")
    }
    commit(agent)
}

async fn restore(service: &impl Service, agent: &Path, old: &Version) -> Result<()> {
    ensure!(verify_backup(agent)? == *old, "backup version mismatch");
    let identity = service.identity().await?;
    service.stop(identity).await?;
    // Keep the backup until the restored service has been verified as well.
    let dir = tempfile::tempdir_in(agent.parent().unwrap())?;
    let link = dir.path().join("restore");
    fs::hard_link(backup(agent), &link)?;
    fs::rename(link, agent)?;
    sync_parent(agent)?;
    service.start().await?;
    service.ready(old).await?;
    commit(agent)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn unrelated_file_or_invalid_transaction_must_not_trigger_service_actions() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join(if cfg!(windows) {
            "monitor-agent.exe"
        } else {
            "monitor-agent"
        });
        let config = dir.path().join("config.toml");
        fs::write(&agent, "original").unwrap();
        fs::write(agent.with_extension("previous"), "unrelated").unwrap();
        let updater = Updater {
            tls: None,
            cfg: Config {
                tls_cert: None,
                tls_key: None,
                client_ca_cert: None,
                control_tls: None,
                download_tls: None,
                agent: agent.clone(),
                agent_config: config,
                control: "http://127.0.0.1:9170".parse().unwrap(),
                token_env: None,
                listen: None,
                updater_token_env: None,
                source: package::Source::Github {
                    repository: "houseme/service-watch".into(),
                },
            },
            token: None,
            downloads: Client::new(),
            probes: Client::new(),
        };
        assert_eq!(updater.recover().await.unwrap(), "no pending upgrade");
        assert_eq!(fs::read(&agent).unwrap(), b"original");
        let staged = dir.path().join("new");
        fs::write(&staged, "candidate").unwrap();
        prepare(&agent, &staged, &Version::new(1, 0, 0)).unwrap();
        fs::rename(staged, &agent).unwrap();
        assert_eq!(verify_backup(&agent).unwrap(), Version::new(1, 0, 0));
        fs::write(&agent, "external").unwrap();
        assert!(updater.recover().await.is_err());
        assert_eq!(fs::read(&agent).unwrap(), b"external");
        fs::write(&agent, "candidate").unwrap();
        fs::write(backup(&agent), "changed").unwrap();
        assert!(updater.recover().await.is_err());
        assert_eq!(fs::read(&agent).unwrap(), b"candidate");
        let _lock = updater.lock().unwrap();
        assert!(updater.lock().is_err());
    }
    use super::*;
    use service::Identity;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Fake {
        agent: PathBuf,
        running: AtomicBool,
        fail: &'static str,
    }
    impl Service for Fake {
        async fn identity(&self) -> Result<Option<Identity>> {
            Ok(self
                .running
                .load(Ordering::SeqCst)
                .then_some(Identity(42, 1)))
        }
        async fn stop(&self, expected: Option<Identity>) -> Result<()> {
            ensure!(expected == self.identity().await?, "changed");
            self.running.store(false, Ordering::SeqCst);
            Ok(())
        }
        async fn start(&self) -> Result<()> {
            ensure!(
                self.fail != "start" || fs::read(&self.agent)? != b"new",
                "could not start"
            );
            self.running.store(true, Ordering::SeqCst);
            Ok(())
        }
        async fn ready(&self, version: &Version) -> Result<()> {
            ensure!(self.running.load(Ordering::SeqCst), "stopped");
            let new = fs::read(&self.agent)? == b"new";
            ensure!(new == (version.major == 2), "version mismatch");
            ensure!(
                self.fail != "both" && !(new && self.fail == "health"),
                "unhealthy"
            );
            Ok(())
        }
    }

    #[tokio::test]
    async fn commits_only_after_readiness_and_recovers_interrupted_replacement() {
        for fail in ["", "start", "health", "both"] {
            let dir = tempfile::tempdir().unwrap();
            let agent = dir.path().join("monitor-agent");
            fs::write(&agent, b"old").unwrap();
            let staged = tempfile::NamedTempFile::new_in(dir.path())
                .unwrap()
                .into_temp_path();
            fs::write(&staged, b"new").unwrap();
            let mut service = Fake {
                agent: agent.clone(),
                running: AtomicBool::new(true),
                fail,
            };
            let old = Version::new(1, 0, 0);
            let result = switch(&service, &agent, staged, &old, &Version::new(2, 0, 0)).await;
            assert_eq!(result.is_ok(), fail.is_empty(), "{result:?}");
            assert_eq!(
                fs::read(&agent).unwrap(),
                if fail.is_empty() { b"new" } else { b"old" }
            );
            assert_eq!(backup(&agent).exists(), fail == "both");
            if fail == "both" {
                service.fail = "";
                restore(&service, &agent, &old).await.unwrap();
                assert!(!backup(&agent).exists());
            }
        }
    }
}
