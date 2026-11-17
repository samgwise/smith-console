//! smith-console: a web console for a `smith serve` daemon.
//!
//! A backend-for-frontend speaking smith's frozen v1 protocol
//! (docs/SERVE_PROTOCOL.md in the smith repo) and nothing else: HTML for the
//! browser (htmx + Alpine), the protocol for the daemon. The UI stack lives
//! entirely in this project; smith never renders a byte of it.

use std::sync::Arc;

use anyhow::Context as _;
use clap::Parser;

/// The console's settings: where the daemon is and how to authenticate.
#[derive(Parser)]
#[command(
    name = "smith-console",
    about = "Web console for a smith serve daemon",
    version
)]
struct Cli {
    /// Bind address for the console itself.
    #[arg(long, default_value = "127.0.0.1:9250")]
    bind: String,
    /// The smith serve daemon's address (env SMITH_DAEMON_URL).
    #[arg(long)]
    daemon_url: Option<String>,
    /// The daemon's bearer token (env SMITH_DAEMON_TOKEN).
    #[arg(long)]
    daemon_token: Option<String>,
    /// The console's operator password (env SMITH_CONSOLE_PASSWORD). Required.
    #[arg(long)]
    operator_password: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();
    let daemon_url = cli
        .daemon_url
        .or_else(|| std::env::var("SMITH_DAEMON_URL").ok())
        .unwrap_or_else(|| "127.0.0.1:9240".to_string());
    let daemon_token = cli
        .daemon_token
        .or_else(|| std::env::var("SMITH_DAEMON_TOKEN").ok())
        .context(
            "the daemon's bearer token is required: pass --daemon-token or set SMITH_DAEMON_TOKEN",
        )?;

    let daemon = Arc::new(smith_console::daemon::DaemonClient::new(
        &daemon_url,
        &daemon_token,
    ));
    let operator_password = cli
        .operator_password
        .or_else(|| std::env::var("SMITH_CONSOLE_PASSWORD").ok())
        .context(
            "the console's operator password is required: pass --operator-password or set SMITH_CONSOLE_PASSWORD",
        )?;

    let app = smith_console::router(daemon, Arc::new(operator_password));

    let listener = tokio::net::TcpListener::bind(&cli.bind)
        .await
        .with_context(|| format!("binding {}", cli.bind))?;
    tracing::info!("smith-console listening on http://{}", cli.bind);
    axum::serve(listener, app).await?;
    Ok(())
}
