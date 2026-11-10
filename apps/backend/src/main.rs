//! `connor-backend`: the Connor server (API + embedded web UI) on 127.0.0.1.
//! `PORT` (default 3001) and `CONNOR_TOKEN` (see `routes::AccessGate`) configure it.

use connor_backend::routes::{AccessGate, RouteHelpers};
use connor_backend::scope::GraphScanHelpers;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3001);
    let root = GraphScanHelpers::resolve_workspace_root();
    connor_backend::config::LayeredSettings::init_global(&root)?;
    RouteHelpers::serve(root, port, AccessGate::from_env(), |url| {
        tracing::info!("Connor is running: open {url}");
    })
    .await?;
    Ok(())
}
