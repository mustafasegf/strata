mod cache;
mod common;
mod fuse;
mod server;

use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::Level;

#[derive(Parser, Debug)]
#[command(version, about = "Strata - distributed FUSE filesystem with caching")]
struct Cli {
    /// Path to mount the FUSE filesystem
    mount_path: String,

    /// Path to the backing store (EFS)
    #[arg(short, long, default_value = "./efs")]
    efs_path: String,

    /// Path to SSD cache directory
    #[arg(short, long, default_value = "./cache")]
    cache_path: String,

    /// Maximum cache size in bytes
    #[arg(long, default_value = "10737418240")] // 10GB
    cache_size: u64,

    /// HTTP server listen address
    #[arg(short, long, default_value = "127.0.0.1:8080")]
    listen: String,
}

#[tokio::main]
async fn main() {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(Level::INFO)
        .finish();

    tracing::subscriber::set_global_default(subscriber).unwrap();

    let cli = Cli::parse();

    // Ensure directories exist
    std::fs::create_dir_all(&cli.efs_path).expect("Failed to create EFS directory");
    std::fs::create_dir_all(&cli.cache_path).expect("Failed to create cache directory");

    let server_url = format!("http://{}", cli.listen);

    // Create shared server state
    let server_state = Arc::new(server::ServerState::new(
        PathBuf::from(&cli.efs_path),
        PathBuf::from(&cli.cache_path),
        cli.cache_size,
    ));

    // Start HTTP server in background
    let listen_addr = cli.listen.clone();
    let server_state_clone = server_state.clone();
    tokio::spawn(async move {
        server::run_server(server_state_clone, &listen_addr).await;
    });

    // Give server a moment to start
    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

    tracing::info!("Mounting FUSE at {}", cli.mount_path);
    tracing::info!("Backing store: {}", cli.efs_path);
    tracing::info!("Cache directory: {}", cli.cache_path);
    tracing::info!("HTTP server: {}", server_url);

    // Run FUSE filesystem
    fuse::run_fuse(&cli.mount_path, &server_url).await;
}
