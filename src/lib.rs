//! The console's router and pages.

use std::sync::Arc;

use askama::Template;
use axum::body::Body;
use axum::extract::{FromRef, FromRequestParts, Path, Query, State};
use axum::http::{StatusCode, header};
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
        .route("/sessions/table", get(sessions_table))
        .route("/sessions/create", post(create_session))
        .route("/sessions/{id}", get(session_view))
        .route("/sessions/{id}/events", get(session_events))
        .route("/sessions/{id}/cancel", post(cancel_turn))
        .route("/sessions/{id}/approvals", post(decide_approval))
        .route("/sessions/{id}/clearance", post(decide_clearance))
        .route("/fleet", get(fleet))
        .route("/fleet/workers/issue", post(issue_worker_token))
        .route("/fleet/workers/{name}/revoke", post(revoke_worker))
        .route("/metrics", get(metrics_page))
        .route("/static/actions.js", get(actions_js))
        .route("/static/console.css", get(console_css))
        .route("/static/htmx.min.js", get(htmx_js))
        .route("/static/alpine.min.js", get(alpine_js))
        .route("/static/transcript.js", get(transcript_js))
        .with_state(state)
}

/// A CSRF check for mutating forms: a 403 rejection when the pair doesn't
/// match (None = the request may proceed).
fn csrf_guard(
    sessions: &auth::SessionStore,
    session: &OperatorSession,
    csrf: &str,
) -> Option<Response> {
    if sessions.csrf_ok(&session.token, csrf) {
        None
    } else {
        Some((StatusCode::FORBIDDEN, "bad csrf token").into_response())
    }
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
    if let Some(rejection) = csrf_guard(&state.sessions, &session, &form.csrf) {
        return rejection;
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

/// One dashboard row: the summary plus the lease picture (which only the
/// per-session status carries). A failed status lookup renders as "—".
pub struct SessionRow {
    pub id: String,
    pub workspace: String,
    pub provider: String,
    pub model: String,
    pub busy: bool,
    pub lease: String,
    pub created_ms: u64,
}

/// Fetch the sessions and enrich each with its lease label. Local sessions
/// (no executor) have no lease; a worker session without a lease state is
/// plain "worker".
async fn collect_rows(daemon: &daemon::DaemonClient) -> (Vec<SessionRow>, bool) {
    let summaries = match daemon.sessions().await {
        Ok(summaries) => summaries,
        Err(e) => {
            tracing::warn!("daemon unreachable: {e:#}");
            return (vec![], false);
        }
    };
    let mut rows = Vec::with_capacity(summaries.len());
    for summary in summaries {
        let lease = match daemon.status(&summary.id).await {
            Ok(status) => match (status.executor, status.lease_state) {
                (None, _) => "local".to_string(),
                (Some(_), Some(lease)) => lease,
                (Some(_), None) => "worker".to_string(),
            },
            Err(e) => {
                tracing::warn!("status lookup failed for {}: {e:#}", summary.id);
                "—".to_string()
            }
        };
        rows.push(SessionRow {
            id: summary.id,
            workspace: summary.workspace,
            provider: summary.provider,
            model: summary.model,
            busy: summary.busy,
            lease,
            created_ms: summary.created_ms,
        });
    }
    (rows, true)
}

/// The dashboard: the daemon's sessions, server-rendered.
#[derive(Template)]
#[template(path = "index.html")]
pub struct IndexTemplate {
    pub rows: Vec<SessionRow>,
    pub daemon_reachable: bool,
    pub csrf: String,
}

async fn index(state: State<AppState>, session: OperatorSession) -> Response {
    let (rows, reachable) = collect_rows(&state.daemon).await;
    let template = IndexTemplate {
        rows,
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

/// The htmx-polled table fragment. The root div carries the polling
/// attributes so each swap re-arms the next poll.
#[derive(Template)]
#[template(path = "sessions_table.html")]
pub struct SessionsTableTemplate {
    pub rows: Vec<SessionRow>,
    pub daemon_reachable: bool,
}

async fn sessions_table(State(state): State<AppState>, _session: OperatorSession) -> Response {
    let (rows, reachable) = collect_rows(&state.daemon).await;
    Html(
        SessionsTableTemplate {
            rows,
            daemon_reachable: reachable,
        }
        .render()
        .unwrap_or_else(|e| format!("template error: {e}")),
    )
    .into_response()
}

#[derive(Deserialize)]
struct CreateForm {
    csrf: String,
    workspace: String,
    provider: Option<String>,
    model: Option<String>,
}

async fn create_session(
    State(state): State<AppState>,
    session: OperatorSession,
    form: axum::Form<CreateForm>,
) -> Response {
    // Creation is a mutation: CSRF-checked.
    if let Some(rejection) = csrf_guard(&state.sessions, &session, &form.csrf) {
        return rejection;
    }
    match state
        .daemon
        .create_session(
            &form.workspace,
            form.provider.as_deref(),
            form.model.as_deref(),
        )
        .await
    {
        // The sandbox (and sidecar) start inside the daemon's create call —
        // this can take a while; redirect once it's up.
        Ok(id) => Redirect::to(&format!("/sessions/{id}")).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("session creation failed: {e:#}"),
        )
            .into_response(),
    }
}

/// The session view: the status header, the action bar and the transcript
/// pane the browser-side renderer fills.
#[derive(Template)]
#[template(path = "session.html")]
pub struct SessionTemplate {
    pub id: String,
    pub csrf: String,
    pub head: Option<SessionHead>,
}

/// The pre-formatted header bits (askama shouldn't reach into Options).
pub struct SessionHead {
    pub workspace: String,
    pub provider: String,
    pub model: String,
    pub busy: bool,
    pub lease: String,
    pub worker: Option<String>,
}

async fn session_view(
    State(state): State<AppState>,
    _session: OperatorSession,
    Path(id): Path<String>,
) -> Response {
    let head = match state.daemon.status(&id).await {
        Ok(status) => {
            let lease = match (&status.executor, &status.lease_state) {
                (None, _) => "local".to_string(),
                (Some(_), Some(lease)) => lease.clone(),
                (Some(_), None) => "worker".to_string(),
            };
            Some(SessionHead {
                workspace: status.workspace,
                provider: status.provider,
                model: status.model,
                busy: status.busy,
                lease,
                worker: status.worker,
            })
        }
        Err(e) => {
            tracing::warn!("status lookup failed for {id}: {e:#}");
            None
        }
    };
    let template = SessionTemplate {
        id,
        csrf: _session.csrf,
        head,
    };
    Html(
        template
            .render()
            .unwrap_or_else(|e| format!("template error: {e}")),
    )
    .into_response()
}

#[derive(Deserialize)]
struct EventsQuery {
    since: Option<u64>,
}

/// The SSE proxy: the daemon's event stream, bytes verbatim — envelopes,
/// heartbeats and replay semantics intact. The browser authenticates with
/// its session cookie; the daemon token never leaves the console.
async fn session_events(
    State(state): State<AppState>,
    _session: OperatorSession,
    Path(id): Path<String>,
    Query(query): Query<EventsQuery>,
) -> Response {
    match state.daemon.session_events(&id, query.since).await {
        Ok(upstream) => (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from_stream(upstream.bytes_stream()),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("the daemon's event stream failed: {e:#}"),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct CancelForm {
    csrf: String,
}

async fn cancel_turn(
    State(state): State<AppState>,
    _session: OperatorSession,
    Path(id): Path<String>,
    form: axum::Form<CancelForm>,
) -> Response {
    // Cancel is a mutation: CSRF-checked.
    if let Some(rejection) = csrf_guard(&state.sessions, &_session, &form.csrf) {
        return rejection;
    }
    match state.daemon.cancel_turn(&id).await {
        Ok(()) => Redirect::to(&format!("/sessions/{id}")).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, format!("cancel failed: {e:#}")).into_response(),
    }
}

#[derive(Deserialize)]
struct ApprovalForm {
    csrf: String,
    decision: String,
    call_id: Option<String>,
}

/// The approval decision (fetch from the modal): 202 when delivered.
async fn decide_approval(
    State(state): State<AppState>,
    _session: OperatorSession,
    Path(id): Path<String>,
    form: axum::Form<ApprovalForm>,
) -> Response {
    // Approvals are mutations: CSRF-checked.
    if let Some(rejection) = csrf_guard(&state.sessions, &_session, &form.csrf) {
        return rejection;
    }
    match state
        .daemon
        .decide_approval(&id, &form.decision, form.call_id.as_deref())
        .await
    {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("approval delivery failed: {e:#}"),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct ClearanceForm {
    csrf: String,
    id: String,
    decision: String,
}

/// The clearance decision (fetch from the banner): 202 when forwarded.
async fn decide_clearance(
    State(state): State<AppState>,
    _session: OperatorSession,
    Path(session_id): Path<String>,
    form: axum::Form<ClearanceForm>,
) -> Response {
    // Clearance decisions are mutations: CSRF-checked.
    if let Some(rejection) = csrf_guard(&state.sessions, &_session, &form.csrf) {
        return rejection;
    }
    match state
        .daemon
        .decide_clearance(&session_id, &form.id, &form.decision)
        .await
    {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("clearance delivery failed: {e:#}"),
        )
            .into_response(),
    }
}

/// The fleet page: workers (with enrolment issue + revoke) and the forge's
/// hosted repos.
#[derive(Template)]
#[template(path = "fleet.html")]
pub struct FleetTemplate {
    pub workers: Vec<daemon::WorkerSummary>,
    pub repos: Vec<String>,
    pub csrf: String,
    pub daemon_reachable: bool,
}

async fn fleet(State(state): State<AppState>, session: OperatorSession) -> Response {
    let (workers, repos, reachable) =
        match tokio::join!(state.daemon.workers(), state.daemon.repos()) {
            (Ok(workers), Ok(repos)) => (workers, repos, true),
            (e, r) => {
                // Either call failing means the daemon is unreachable or
                // old; show what we have and flag it.
                let (workers, repos) = (e.unwrap_or_default(), r.unwrap_or_default());
                (workers, repos, false)
            }
        };
    Html(
        FleetTemplate {
            workers,
            repos,
            csrf: session.csrf,
            daemon_reachable: reachable,
        }
        .render()
        .unwrap_or_else(|e| format!("template error: {e}")),
    )
    .into_response()
}

#[derive(Deserialize)]
struct IssueForm {
    csrf: String,
    name: String,
}

/// Issue a one-time enrolment token; the reply is the fragment showing it
/// (htmx swaps it into the page). Mutations are CSRF-checked.
async fn issue_worker_token(
    State(state): State<AppState>,
    _session: OperatorSession,
    form: axum::Form<IssueForm>,
) -> Response {
    if let Some(rejection) = csrf_guard(&state.sessions, &_session, &form.csrf) {
        return rejection;
    }
    // Destructure: the handler moves fields out of the form below.
    let axum::Form(form) = form;
    match state.daemon.issue_enrolment(&form.name).await {
        Ok(token) => Html(
            IssuedTokenTemplate {
                name: form.name,
                token,
            }
            .render()
            .unwrap_or_else(|e| format!("template error: {e}")),
        )
        .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("issuing the enrolment token failed: {e:#}"),
        )
            .into_response(),
    }
}

/// The fragment htmx swaps in after an issue: the token, shown once.
#[derive(Template)]
#[template(path = "issued_token.html")]
pub struct IssuedTokenTemplate {
    pub name: String,
    pub token: String,
}

#[derive(Deserialize)]
struct RevokeForm {
    csrf: String,
}

async fn revoke_worker(
    State(state): State<AppState>,
    _session: OperatorSession,
    Path(name): Path<String>,
    form: axum::Form<RevokeForm>,
) -> Response {
    // Revocation is a mutation: CSRF-checked (and confirm'd client-side).
    if let Some(rejection) = csrf_guard(&state.sessions, &_session, &form.csrf) {
        return rejection;
    }
    match state.daemon.revoke_worker(&name).await {
        Ok(()) => Redirect::to("/fleet").into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("revoking {name} failed: {e:#}"),
        )
            .into_response(),
    }
}

/// One parsed line of the Prometheus text: `name{labels} value`.
pub struct MetricRow {
    pub name: String,
    pub labels: String,
    pub value: String,
}

/// Parse the Prometheus text format into rows. Comment (`#`) and empty
/// lines are dropped; a trailing timestamp token is ignored.
fn parse_metrics(text: &str) -> Vec<MetricRow> {
    text.lines()
        .filter(|line| !line.trim().is_empty() && !line.trim().starts_with('#'))
        .filter_map(|line| {
            // split_whitespace ignores leading/trailing whitespace itself.
            let mut tokens = line.split_whitespace();
            let head = tokens.next()?;
            let value = tokens.next()?;
            let _timestamp = tokens.next();
            let (name, labels) = match head.find('{') {
                Some(brace) if head.ends_with('}') => (&head[..brace], &head[brace..]),
                _ => (head, ""),
            };
            Some(MetricRow {
                name: name.to_string(),
                labels: labels.to_string(),
                value: value.to_string(),
            })
        })
        .collect()
}

/// The metrics page: the daemon's Prometheus text, as a table.
#[derive(Template)]
#[template(path = "metrics.html")]
pub struct MetricsTemplate {
    pub rows: Vec<MetricRow>,
    pub daemon_reachable: bool,
}

async fn metrics_page(State(state): State<AppState>, _session: OperatorSession) -> Response {
    let (rows, reachable) = match state.daemon.metrics().await {
        Ok(text) => (parse_metrics(&text), true),
        Err(e) => {
            tracing::warn!("daemon unreachable: {e:#}");
            (vec![], false)
        }
    };
    Html(
        MetricsTemplate {
            rows,
            daemon_reachable: reachable,
        }
        .render()
        .unwrap_or_else(|e| format!("template error: {e}")),
    )
    .into_response()
}

/// The modal/banner wiring for approvals and clearances (vanilla JS).
async fn actions_js() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/javascript")],
        include_str!("../static/actions.js"),
    )
        .into_response()
}

/// The transcript renderer (vanilla JS, no build step).
async fn transcript_js() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/javascript")],
        include_str!("../static/transcript.js"),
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
