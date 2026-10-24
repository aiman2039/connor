use std::net::SocketAddr;

use connor_backend::routes::{RouteHelpers, SharedState};
use connor_backend::scope::GraphScanHelpers;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let workspace_root = GraphScanHelpers::resolve_workspace_root();
    let state = SharedState::new(workspace_root.clone());
    let app = RouteHelpers::build_router(state);

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3001);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    tracing::info!(
        "Connor harness server listening on http://{addr} (workspace: {})",
        workspace_root.display()
    );

    let listener = TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
