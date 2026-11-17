//! The console's router and pages.

use std::sync::Arc;

use askama::Template;
use axum::response::{Html, IntoResponse, Response};
use axum::{Router, routing::get};

pub mod daemon;

/// The console's shared state.
#[derive(Clone)]
pub struct AppState {
    pub daemon: Arc<daemon::DaemonClient>,
}

pub fn router(daemon: Arc<daemon::DaemonClient>) -> Router {
    let state = AppState { daemon };
    Router::new()
        .route("/health", get(health))
        .route("/", get(index))
        .route("/static/console.css", get(console_css))
        .route("/static/htmx.min.js", get(htmx_js))
        .route("/static/alpine.min.js", get(alpine_js))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}

/// The dashboard: the daemon's sessions, server-rendered.
#[derive(Template)]
#[template(path = "index.html")]
pub struct IndexTemplate {
    pub sessions: Vec<daemon::SessionSummary>,
    pub daemon_reachable: bool,
}

async fn index(state: axum::extract::State<AppState>) -> Response {
    let (sessions, reachable) = match state.daemon.sessions().await {
        Ok(sessions) => (sessions, true),
        Err(e) => {
            tracing::warn!("daemon unreachable: {e:#}");
            (vec![], false)
        }
    };
    let template = IndexTemplate {
        sessions,
        daemon_reachable: reachable,
    };
    Html(
        template
            .render()
            .unwrap_or_else(|e| format!("template error: {e}")),
    )
    .into_response()
}

/// The stylesheet, served inline (one file, no asset pipeline).
async fn console_css() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/css")],
        include_str!("../static/console.css"),
    )
        .into_response()
}

/// The vendored htmx library (no CDN, no build step).
async fn htmx_js() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/javascript")],
        include_str!("../static/htmx.min.js"),
    )
        .into_response()
}

/// The vendored Alpine library (no CDN, no build step).
async fn alpine_js() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/javascript")],
        include_str!("../static/alpine.min.js"),
    )
        .into_response()
}
