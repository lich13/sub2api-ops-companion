//! Standalone settlement service, used by the integration tests. Deployments
//! run the same service inside `sub2ops-server`.
use settlement::{config::Config, error::Result};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "settlement=info".into()),
        )
        .with_target(false)
        // Commands print their results on stdout.
        .with_writer(std::io::stderr)
        .init();
    if let Err(e) = run().await {
        tracing::error!(status = e.status, reason = %e.message, "service stopped");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let config = Config::env()?;
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if !arguments.is_empty() {
        return settlement::cli(&config, &arguments).await;
    }
    let bind = config.bind;
    let service = settlement::start(config, None).await?;
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let result = axum::serve(
        listener,
        service
            .app
            .router()
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;
    service.shutdown().await;
    result?;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal registration");
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
