//! Manage only the packaged service-watch Agent, never an attached workload.
use super::*;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity(pub u32, pub u64);

pub(super) trait Service: Sync {
    async fn identity(&self) -> Result<Option<Identity>>;
    async fn stop(&self, expected: Option<Identity>) -> Result<()>;
    async fn start(&self) -> Result<()>;
    async fn ready(&self, version: &Version) -> Result<()>;
}

pub(super) struct Local<'a> {
    pub agent: &'a Path,
    pub endpoint: &'a Url,
    pub token: Option<&'a str>,
    pub client: &'a Client,
}

#[cfg(unix)]
async fn command(args: &[&str]) -> Result<std::process::Output> {
    let bin = if cfg!(target_os = "macos") {
        "/bin/launchctl"
    } else {
        "/usr/bin/systemctl"
    };
    Ok(tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new(bin)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await??)
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn pid() -> Result<Option<u32>> {
    let out = command(&[
        "show",
        "--property=MainPID",
        "--value",
        "service-watch.service",
    ])
    .await?;
    ensure!(out.status.success(), "systemd query failed");
    let pid = std::str::from_utf8(&out.stdout)?.trim().parse()?;
    Ok((pid != 0).then_some(pid))
}

#[cfg(target_os = "macos")]
const LABEL: &str = "system/com.houseme.service-watch";
#[cfg(target_os = "macos")]
async fn pid() -> Result<Option<u32>> {
    let out = command(&["print", LABEL]).await?;
    if !out.status.success() {
        ensure!(
            out.status.code() == Some(113)
                || String::from_utf8_lossy(&out.stderr).contains("Could not find service"),
            "launchd query failed"
        );
        return Ok(None);
    }
    Ok(std::str::from_utf8(&out.stdout)?
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = "))
        .map(str::parse)
        .transpose()?)
}

#[cfg(windows)]
fn scm() -> Result<windows_service::service::Service> {
    use windows_service::{
        service::ServiceAccess as A,
        service_manager::{ServiceManager, ServiceManagerAccess},
    };
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    Ok(manager.open_service("service-watch", A::QUERY_STATUS | A::START | A::STOP)?)
}
#[cfg(windows)]
async fn pid() -> Result<Option<u32>> {
    Ok(scm()?.query_status()?.process_id.filter(|p| *p != 0))
}

impl Service for Local<'_> {
    async fn identity(&self) -> Result<Option<Identity>> {
        let Some(id) = pid().await? else {
            return Ok(None);
        };
        let mut system = System::new()?;
        let process_id = Pid::from_u32(id);
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[process_id]),
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        let process = system
            .process(process_id)
            .context("service process disappeared")?;
        ensure!(
            process.start_time() > 0
                && process
                    .exe()
                    .context("service path unavailable")?
                    .canonicalize()?
                    == self.agent,
            "service identity mismatch"
        );
        Ok(Some(Identity(id, process.start_time())))
    }

    async fn stop(&self, expected: Option<Identity>) -> Result<()> {
        ensure!(
            self.identity().await? == expected,
            "service changed during upgrade"
        );
        #[cfg(target_os = "macos")]
        if expected.is_some() || command(&["print", LABEL]).await?.status.success() {
            ensure!(
                command(&["bootout", LABEL]).await?.status.success(),
                "launchd bootout failed"
            );
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        ensure!(
            command(&["stop", "service-watch.service"])
                .await?
                .status
                .success(),
            "systemd stop failed"
        );
        #[cfg(windows)]
        tokio::task::spawn_blocking(|| -> Result<()> {
            use windows_service::service::ServiceState;
            let service = scm()?;
            if !matches!(
                service.query_status()?.current_state,
                ServiceState::Stopped | ServiceState::StopPending
            ) {
                service.stop()?;
            }
            for _ in 0..90 {
                if service.query_status()?.current_state == ServiceState::Stopped {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            ensure!(
                service.query_status()?.current_state == ServiceState::Stopped,
                "SCM stop timed out"
            );
            Ok(())
        })
        .await??;
        ensure!(pid().await?.is_none(), "service has not stopped");
        Ok(())
    }

    async fn start(&self) -> Result<()> {
        #[cfg(target_os = "macos")]
        ensure!(
            command(&[
                "bootstrap",
                "system",
                "/Library/LaunchDaemons/com.houseme.service-watch.plist"
            ])
            .await?
            .status
            .success(),
            "launchd bootstrap failed"
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = command(&["reset-failed", "service-watch.service"]).await;
            ensure!(
                command(&["start", "service-watch.service"])
                    .await?
                    .status
                    .success(),
                "systemd start failed"
            );
        }
        #[cfg(windows)]
        scm()?.start::<&std::ffi::OsStr>(&[])?;
        Ok(())
    }

    async fn ready(&self, version: &Version) -> Result<()> {
        #[derive(Deserialize)]
        struct Status {
            ready: bool,
        }
        #[derive(Deserialize)]
        struct Report {
            agent_version: String,
            status: Status,
        }
        let expected = version.to_string();
        let check = async {
            let mut previous = None;
            loop {
                let mut request = self
                    .client
                    .get(self.endpoint.clone())
                    .timeout(Duration::from_secs(3));
                if let Some(token) = self.token {
                    request = request.bearer_auth(token)
                }
                let ready = match request.send().await {
                    Ok(response) if response.status().is_success() => response
                        .json::<Report>()
                        .await
                        .is_ok_and(|d| d.status.ready && d.agent_version == expected),
                    _ => false,
                };
                let current = if ready {
                    self.identity().await.ok().flatten()
                } else {
                    None
                };
                if current.is_some() && current == previous {
                    break;
                }
                previous = current;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), check)
            .await
            .context("Agent readiness or version check failed")
    }
}
