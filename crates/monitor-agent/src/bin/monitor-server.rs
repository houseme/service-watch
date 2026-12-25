//! Fleet server. No agent runtime or local process management.
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about = "service-watch fleet dashboard")]
struct Args {
    #[cfg(feature = "postgres")]
    #[command(subcommand)]
    maintenance: Option<Maintenance>,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    check_config: bool,
    /// Print provisional archived node-days for a UTC month (YYYY-MM) and exit.
    #[cfg(feature = "postgres")]
    #[arg(long, requires_all = ["usage_group","config"], conflicts_with = "check_config")]
    usage_month: Option<String>,
    /// Exact named group to include in the local usage report.
    #[cfg(feature = "postgres")]
    #[arg(long, requires = "usage_month")]
    usage_group: Option<String>,
    /// Start the local Server and its native read-only dashboard.
    #[cfg(feature = "desktop")]
    #[cfg_attr(feature = "postgres", arg(conflicts_with = "usage_month"))]
    #[arg(long, conflicts_with = "check_config")]
    desktop: bool,
    #[cfg(feature = "desktop")]
    #[arg(long, requires = "desktop")]
    ca_cert: Option<PathBuf>,
    #[cfg(feature = "desktop")]
    #[arg(long,requires_all=["desktop","client_key"])]
    client_cert: Option<PathBuf>,
    #[cfg(feature = "desktop")]
    #[arg(long,requires_all=["desktop","client_cert"])]
    client_key: Option<PathBuf>,
}

#[cfg(feature = "postgres")]
#[derive(clap::Subcommand)]
enum Maintenance {
    /// Offline export of Server configuration, audit and optional PostgreSQL samples.
    Backup { output: PathBuf },
    /// Check the manifest and file digests without starting the Server.
    Verify { source: PathBuf },
    /// Restore into a new directory and an empty archive.
    Restore {
        source: PathBuf,
        output: PathBuf,
        #[arg(long)]
        postgres_env: Option<String>,
    },
    /// Preview archive retention by group and UTC epoch second. Delete only with --apply.
    Prune {
        #[arg(long)]
        group: String,
        #[arg(long)]
        before: i64,
        #[arg(long)]
        apply: bool,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    #[cfg(feature = "postgres")]
    if let Some(cmd) = args.maintenance {
        use monitor_core::server::Server;
        if args.check_config || args.usage_month.is_some() {
            return Err("use one operation at a time".into());
        }
        #[cfg(feature = "desktop")]
        if args.desktop {
            return Err("maintenance is offline".into());
        }
        let config = || {
            args.config
                .as_deref()
                .ok_or("expected --config before subcommand")
        };
        let result = match cmd {
            Maintenance::Backup { output } => Server::backup(config()?, &output).await?,
            Maintenance::Verify { source } => Server::verify_backup(&source)?,
            Maintenance::Restore {
                source,
                output,
                postgres_env,
            } => Server::restore_backup(&source, &output, postgres_env.as_deref()).await?,
            Maintenance::Prune {
                group,
                before,
                apply,
            } => {
                Server::from_toml(&std::fs::read_to_string(config()?)?)?
                    .prune_archive(&group, before, apply)
                    .await?
            }
        };
        println!("{result}");
        return Ok(());
    }
    let text = match args.config {
        Some(path) => std::fs::read_to_string(path)?,
        None => String::new(),
    };
    let server = monitor_core::server::Server::from_toml(&text)?;
    #[cfg(feature = "postgres")]
    if let (Some(month), Some(group)) = (args.usage_month, args.usage_group) {
        println!("{}", server.usage_report(&group, &month).await?);
        return Ok(());
    }
    if args.check_config {
        println!("config ok");
        return Ok(());
    }
    #[cfg(feature = "desktop")]
    if args.desktop {
        let tls = (args.ca_cert.is_some() || args.client_cert.is_some()).then_some(
            monitor_core::tls::ClientTls {
                ca_cert: args.ca_cert,
                client_cert: args.client_cert,
                client_key: args.client_key,
            },
        );
        return server.run_desktop_with_tls(tls).await;
    }
    server.run().await?;
    Ok(())
}
