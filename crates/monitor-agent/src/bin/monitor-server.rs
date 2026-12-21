//! Read-only fleet server. No agent runtime or local process management.
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Read-only service-watch fleet dashboard")]
struct Args {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    check_config: bool,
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
    server.run().await?;
    Ok(())
}
