//! Read-only client for an existing local Server.
#![cfg_attr(windows, windows_subsystem = "windows")]
use clap::Parser;
use std::net::SocketAddr;

#[derive(Parser)]
#[command(
    name = env!("CARGO_BIN_NAME"),
    version,
    about = "View a running service-watch Server on this computer"
)]
struct Args {
    /// Server address. Only loopback addresses are accepted.
    #[arg(long, default_value = "127.0.0.1:9180")]
    connect: SocketAddr,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    monitor_core::server::desktop::open(Args::parse().connect)
}
