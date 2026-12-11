use clap::Parser;
pub use rc_troll_config::{Config, RemoteConfig};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "rc-troll", version, about = "Remote Come Troll server")]
pub struct Args {
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// Override server.port from the configuration (default 8787).
    #[arg(long)]
    pub port: Option<u16>,
    #[arg(long)]
    pub no_connect: bool,
    #[arg(long)]
    pub connect_key: Option<PathBuf>,
    #[arg(long)]
    pub profile_dir: Vec<PathBuf>,
    #[arg(long)]
    pub open: bool,
    #[arg(long)]
    pub qr: bool,
    #[arg(long)]
    pub discover: bool,
}
