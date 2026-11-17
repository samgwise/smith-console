//! The console's router and pages.

use std::sync::Arc;

use askama::Template;
use axum::extract::{FromRef, FromRequestParts, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Router, routing::get, routing::post};
use serde::Deserialize;

pub mod auth;
pub mod daemon;

/// The console's shared state.
#[derive(Clone)]
pub struct AppState {
    pub daemon: Arc<daemon::DaemonClient>,
    pub operator_password: Arc<String>,
    pub sessions: Arc<auth::SessionStore>,
}

/// The operator's session, extracted from the request (a redirect to /login
/// when absent or expired).
pub struct OperatorSession {
    pub token: String,
    pub csrf: String,
}

impl<S> FromRequestParts<S> for OperatorSession
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let AppState { sessions, .. } = AppState::from_ref(state);
        let token = auth::session_cookie(&parts.headers);
        let Some(token) = token.filter(|t| sessions.is_live(t)) else {
            return Err(auth::login_redirect());
        };
        let csrf = sessions.csrf_of(&token).unwrap_or_default();
        Ok(Self { token, csrf })
    }
}

pub fn router(daemon: Arc<daemon::DaemonClient>, operator_password: Arc<String>) -> Router {
    let state = AppState {
        daemon,
        operator_password,
        sessions: Arc::new(auth::SessionStore::default()),
    };
    Router::new()
        .route("/health", get(health))
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", post(logout))
        .route("/", get(index))
        .route("/static/console.css", get(console_css))
        .route("/static/htmx.min.js", get(htmx_js))
        .route("/static/alpine.min.js", get(alpine_js))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}

#[derive(Deserialize)]
struct LoginForm {
    password: String,
}

#[derive(Deserialize)]
struct LogoutForm {
    csrf: String,
}

#[derive(Template)]
#[template(path = "login.html")]
pub struct LoginTemplate {
    pub error: bool,
}

async fn login_page() -> Response {
    Html(
        LoginTemplate { error: false }
            .render()
            .unwrap_or_else(|e| format!("template error: {e}")),
    )
    .into_response()
}

async fn login_submit(State(state): State<AppState>, form: axum::Form<LoginForm>) -> Response {
    if !state
        .sessions
        .check_password(&form.password, &state.operator_password)
    {
        tracing::warn!("a login attempt failed");
        return (
            StatusCode::UNAUTHORIZED,
            Html(LoginTemplate { error: true }.render().unwrap_or_default()),
        )
            .into_response();
    }
    let (token, _csrf) = state.sessions.create();
    (
        StatusCode::SEE_OTHER,
        [(
            axum::http::header::SET_COOKIE,
            auth::session_cookie_header(&token),
        )],
        Redirect::to("/"),
    )
        .into_response()
}

async fn logout(
    State(state): State<AppState>,
    session: OperatorSession,
    form: axum::Form<LogoutForm>,
) -> Response {
    // Logout is a mutation: CSRF-checked.
    if !state.sessions.csrf_ok(&session.token, &form.csrf) {
        return (StatusCode::FORBIDDEN, "bad csrf token").into_response();
    }
    state.sessions.remove(&session.token);
    (
        StatusCode::SEE_OTHER,
        [(
            axum::http::header::SET_COOKIE,
            format!("{}=; Path=/; Max-Age=0", auth::SESSION_COOKIE),
        )],
        Redirect::to("/login"),
    )
        .into_response()
}

/// The dashboard: the daemon's sessions, server-rendered.
#[derive(Template)]
#[template(path = "index.html")]
pub struct IndexTemplate {
    pub sessions: Vec<daemon::SessionSummary>,
    pub daemon_reachable: bool,
    pub csrf: String,
}

async fn index(state: State<AppState>, session: OperatorSession) -> Response {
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
        csrf: session.csrf.clone(),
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
