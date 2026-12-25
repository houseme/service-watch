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
    /// Use HTTPS with the system roots. Certificate flags also enable HTTPS.
    #[arg(long)]
    tls: bool,
    #[arg(long)]
    ca_cert: Option<std::path::PathBuf>,
    #[arg(long, requires = "client_key")]
    client_cert: Option<std::path::PathBuf>,
    #[arg(long, requires = "client_cert")]
    client_key: Option<std::path::PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let tls = (args.ca_cert.is_some() || args.client_cert.is_some()).then_some(
        monitor_core::tls::ClientTls {
            ca_cert: args.ca_cert,
            client_cert: args.client_cert,
            client_key: args.client_key,
        },
    );
    monitor_core::server::desktop::open_with_tls(args.connect, args.tls || tls.is_some(), tls)
}
