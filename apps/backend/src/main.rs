use std::net::SocketAddr;

use connor_backend::llm::ModelSettings;
use connor_backend::routes::{ModelHandle, PersistHelpers, RouteHelpers, SharedState};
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
    let model = ModelSettings::from_env()
        .and_then(|settings| {
            let client = settings.client()?;
            Ok(ModelHandle { settings, client })
        })
        .map_err(|err| err.to_string());
    match &model {
        Ok(handle) => tracing::info!("model: {}", handle.settings.label()),
        Err(reason) => tracing::warn!("model unavailable: {reason}"),
    }
    let state = SharedState::new(workspace_root.clone(), model);
    PersistHelpers::spawn(std::sync::Arc::clone(&state));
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
