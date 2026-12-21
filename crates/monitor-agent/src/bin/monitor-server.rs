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
    /// Start the local Server and its native read-only dashboard.
    #[cfg(feature = "desktop")]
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
