//! Independent installer for the local monitor-agent service.
use clap::{Parser, ValueEnum};
use std::path::PathBuf;

#[derive(Clone, ValueEnum)]
enum Action {
    Check,
    Install,
    Recover,
    Serve,
}

#[derive(Parser)]
#[command(
    name = env!("CARGO_BIN_NAME"),
    version,
    about = "Verify, install or recover a local service-watch Agent release"
)]
struct Args {
    #[arg(long)]
    config: PathBuf,
    #[arg(value_enum)]
    action: Action,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let updater = monitor_core::updater::Updater::load(&args.config)?;
    match args.action {
        Action::Check => println!("{}", updater.check().await?),
        Action::Install => println!("{}", updater.install(None).await?),
        Action::Recover => println!("{}", updater.recover().await?),
        Action::Serve => updater.serve().await?,
    }
    Ok(())
}
