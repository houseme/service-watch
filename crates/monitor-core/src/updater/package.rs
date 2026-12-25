//! Release discovery and bounded extraction. Archive paths are never used as destinations.
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, Write},
};

const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
const MAX_AGENT: u64 = 128 * 1024 * 1024;
const MAX_METADATA: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Source {
    Github {
        repository: String,
    },
    Manifest {
        url: Url,
    },
    Direct {
        url: Url,
        version: String,
        sha256: String,
    },
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    target: String,
    url: Url,
    sha256: String,
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: Url,
    digest: Option<String>,
}

pub(super) struct Package {
    pub version: Version,
    pub(super) url: Url,
    sha256: String,
    target: &'static str,
}

fn platform() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") if cfg!(target_env = "gnu") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("windows", "x86_64") if cfg!(target_env = "msvc") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") if cfg!(target_env = "msvc") => Ok("aarch64-pc-windows-msvc"),
        _ => bail!("no release package for this platform"),
    }
}
fn version(text: &str) -> Result<Version> {
    let v = Version::parse(text.strip_prefix('v').unwrap_or(text))?;
    ensure!(
        v.pre.is_empty() && v.build.is_empty(),
        "expected a stable release"
    );
    Ok(v)
}
fn validate_url(url: &Url) -> Result<()> {
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "release source requires HTTPS without embedded credentials or fragment"
    );
    Ok(())
}

async fn download(client: &Client, url: &Url, limit: u64, mut dest: impl Write) -> Result<String> {
    validate_url(url)?;
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|e| e.without_url())?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "release HTTP {}",
        response.status()
    );
    ensure!(
        response.content_length().unwrap_or(0) <= limit,
        "download too large"
    );
    let mut total = 0;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
        total += chunk.len() as u64;
        ensure!(total <= limit, "download too large");
        hash.update(&chunk);
        dest.write_all(&chunk)?;
    }
    Ok(hex_digest(hash))
}
pub(super) fn hex_digest(hash: Sha256) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").expect("String writes are infallible");
    }
    hex
}

fn asset<'a>(release: &'a Release, name: &str) -> Result<&'a Asset> {
    let mut entries = release.assets.iter().filter(|a| a.name == name);
    let selected = entries.next().context("release asset missing")?;
    ensure!(entries.next().is_none(), "duplicate release asset");
    Ok(selected)
}

fn checksum(text: &str, name: &str) -> Result<String> {
    let mut matches = text.lines().filter_map(|line| {
        let (hash, file) = line.split_once(' ')?;
        (file
            .trim()
            .trim_start_matches('*')
            .strip_prefix("./")
            .unwrap_or(file.trim().trim_start_matches('*'))
            == name)
            .then_some(hash)
    });
    let value = matches.next().context("package missing from SHA256SUMS")?;
    ensure!(matches.next().is_none(), "ambiguous SHA256SUMS");
    Ok(value.into())
}

impl Source {
    pub async fn resolve(&self, client: &Client) -> Result<Package> {
        let target = platform()?;
        let mut bytes = Vec::new();
        let (v, url, hash) = match self {
            Self::Github { repository } => {
                ensure!(
                    repository.split('/').count() == 2
                        && repository.split('/').all(|p| !p.is_empty()
                            && !matches!(p, "." | "..")
                            && p.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
                    "expected owner/repository"
                );
                let api = Url::parse(&format!(
                    "https://api.github.com/repos/{repository}/releases/latest"
                ))?;
                download(client, &api, MAX_METADATA, &mut bytes).await?;
                let release: Release = serde_json::from_slice(&bytes)?;
                ensure!(
                    !release.draft && !release.prerelease,
                    "not a stable GitHub release"
                );
                let v = version(&release.tag_name)?;
                let suffix = if cfg!(windows) { "zip" } else { "tar.gz" };
                let name = format!("service-watch-{v}-{target}.{suffix}");
                let package = asset(&release, &name)?;
                let hash = if let Some(digest) = package
                    .digest
                    .as_deref()
                    .and_then(|s| s.strip_prefix("sha256:"))
                {
                    digest.to_owned()
                } else {
                    bytes.clear();
                    download(
                        client,
                        &asset(&release, "SHA256SUMS")?.browser_download_url,
                        MAX_METADATA,
                        &mut bytes,
                    )
                    .await?;
                    checksum(std::str::from_utf8(&bytes)?, &name)?
                };
                (v, package.browser_download_url.clone(), hash)
            }
            Self::Manifest { url } => {
                download(client, url, MAX_METADATA, &mut bytes).await?;
                let m: Manifest = serde_json::from_slice(&bytes)?;
                ensure!(m.target == target, "manifest target mismatch");
                (version(&m.version)?, m.url, m.sha256)
            }
            Self::Direct {
                url,
                version: v,
                sha256,
            } => (version(v)?, url.clone(), sha256.clone()),
        };
        validate_url(&url)?;
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "expected SHA-256 hex digest"
        );
        Ok(Package {
            version: v,
            url,
            sha256: hash.to_ascii_lowercase(),
            target,
        })
    }
}
impl Package {
    pub async fn stage(
        &self,
        client: &Client,
        dir: &std::path::Path,
    ) -> Result<tempfile::NamedTempFile> {
        let mut archive = tempfile::tempfile_in(dir)?;
        let actual = download(client, &self.url, MAX_PACKAGE, &mut archive).await?;
        ensure!(actual == self.sha256, "package SHA-256 mismatch");
        let mut staged = tempfile::Builder::new()
            .suffix(std::env::consts::EXE_SUFFIX)
            .tempfile_in(dir)?;
        let root = format!("service-watch-{}-{}", self.version, self.target);
        tokio::task::spawn_blocking(move || -> Result<_> {
            archive.rewind()?;
            extract(archive, &root, cfg!(windows), staged.as_file_mut())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                staged
                    .as_file()
                    .set_permissions(std::fs::Permissions::from_mode(0o755))?;
            }
            staged.as_file().sync_all()?;
            Ok(staged)
        })
        .await?
    }
}

fn copy_agent(reader: impl Read, out: &mut File) -> Result<()> {
    let size = std::io::copy(&mut reader.take(MAX_AGENT + 1), out)?;
    ensure!((1..=MAX_AGENT).contains(&size), "invalid Agent size");
    Ok(())
}

fn extract(file: File, root: &str, windows: bool, out: &mut File) -> Result<()> {
    let mut found = false;
    if windows {
        let mut zip = zip::ZipArchive::new(file)?;
        let expected = format!("{root}/monitor-agent.exe");
        ensure!(zip.len() <= 1024, "too many ZIP entries");
        for i in 0..zip.len() {
            let entry = zip.by_index(i)?;
            if entry.name()?.replace('\\', "/") == expected {
                ensure!(
                    !found && entry.is_file() && !entry.is_symlink(),
                    "invalid or duplicate Agent"
                );
                copy_agent(entry, out)?;
                found = true;
            }
        }
    } else {
        let decoder = flate2::read::GzDecoder::new(file);
        let mut tar = tar::Archive::new(decoder.take(MAX_PACKAGE * 2));
        let expected = format!("{root}/monitor-agent");
        for (index, entry) in tar.entries()?.enumerate() {
            ensure!(index < 1024, "too many tar entries");
            let entry = entry?;
            if entry.path_bytes().as_ref() == expected.as_bytes() {
                ensure!(
                    !found && entry.header().entry_type().is_file(),
                    "invalid or duplicate Agent"
                );
                copy_agent(entry, out)?;
                found = true;
            }
        }
    }
    ensure!(found, "expected Agent missing from release package");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn fixture(root: &str, windows: bool) -> Vec<u8> {
        if windows {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file(
                format!("{root}/monitor-agent.exe"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"candidate").unwrap();
            zip.finish().unwrap().into_inner()
        } else {
            let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            let mut header = tar::Header::new_gnu();
            header.set_size(9);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    format!("{root}/monitor-agent"),
                    &b"candidate"[..],
                )
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap()
        }
    }

    #[test]
    fn exact_archive_member_only() {
        for windows in [true, false] {
            for root in ["expected", "wrong"] {
                let mut input = tempfile::tempfile().unwrap();
                input.write_all(&fixture(root, windows)).unwrap();
                input.rewind().unwrap();
                let mut out = tempfile::tempfile().unwrap();
                assert_eq!(
                    extract(input, "expected", windows, &mut out).is_ok(),
                    root == "expected"
                );
                assert_eq!(
                    out.metadata().unwrap().len(),
                    if root == "expected" { 9 } else { 0 }
                );
            }
        }
    }

    #[test]
    fn release_contract_rejects_wrong_asset_or_prerelease() {
        let release:Release=serde_json::from_str(r#"{"tag_name":"v1.2.3","draft":false,"prerelease":false,"assets":[{"name":"app.zip","browser_download_url":"https://example.org/app.zip"}]}"#).unwrap();
        assert_eq!(version(&release.tag_name).unwrap(), Version::new(1, 2, 3));
        assert!(version("v1.2.3-rc.0").is_err());
        assert!(asset(&release, "app.zip").is_ok());
        assert!(asset(&release, "other.zip").is_err());
        assert_eq!(
            checksum("abc  ./app.zip\ndef  ./another.zip", "app.zip").unwrap(),
            "abc"
        );
        assert!(checksum("abc  ./app.zip\ndef  app.zip", "app.zip").is_err());
        assert!(validate_url(&Url::parse("http://example.org/pkg").unwrap()).is_err());
    }

    #[cfg(feature = "control-http")]
    #[tokio::test]
    async fn https_manifest_and_direct_package_are_verified() {
        use axum::{Json, Router, routing::get};
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let ca = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
            cert.cert.pem().into_bytes(),
            cert.signing_key.serialize_pem().into_bytes(),
        )
        .await
        .unwrap();
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        tcp.set_nonblocking(true).unwrap();
        let base = format!("https://{}", tcp.local_addr().unwrap());
        let target = platform().unwrap();
        let data = fixture(&format!("service-watch-1.2.3-{target}"), cfg!(windows));
        let hash = Sha256::digest(&data)
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect::<Vec<_>>()
            .concat();
        let manifest = serde_json::json!({"version":"1.2.3","target":target,"url":format!("{base}/package"),"sha256":hash});
        let app = Router::new()
            .route("/latest", get(async move || Json(manifest)))
            .route("/package", get(async move || data));
        tokio::spawn(async move {
            axum_server::from_tcp_rustls(tcp, tls)
                .unwrap()
                .serve(app.into_make_service())
                .await
                .unwrap()
        });
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .tls_certs_only([ca])
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = Source::Manifest {
            url: Url::parse(&format!("{base}/latest")).unwrap(),
        };
        let package = source.resolve(&client).await.unwrap();
        let staged = package.stage(&client, dir.path()).await.unwrap();
        assert_eq!(std::fs::read(staged.path()).unwrap(), b"candidate");
        for (digest, ok) in [(hash, true), ("0".repeat(64), false)] {
            let direct = Source::Direct {
                url: package.url.clone(),
                version: "1.2.3".into(),
                sha256: digest,
            };
            assert_eq!(
                direct
                    .resolve(&client)
                    .await
                    .unwrap()
                    .stage(&client, dir.path())
                    .await
                    .is_ok(),
                ok
            );
        }
    }
}
