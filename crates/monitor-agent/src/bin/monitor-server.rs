//! Fleet server. No agent runtime or local process management.
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about = "service-watch fleet dashboard")]
struct Args {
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
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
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
        return server.run_desktop().await;
    }
    server.run().await?;
    Ok(())
}
