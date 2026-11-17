//! A stub `smith serve`: the documented shapes from docs/SERVE_PROTOCOL.md,
//! served from a table, plus a recorder so tests can assert exactly what the
//! console sent. The stub IS the protocol contract for unit tests.

use std::sync::{Arc, Mutex};

/// Every stub hit, recorded as "METHOD path?query body" lines.
pub type Recorder = Arc<Mutex<Vec<String>>>;

pub fn recorder() -> Recorder {
    Arc::new(Mutex::new(Vec::new()))
}

/// The two SSE envelopes + one keep-alive the events stub serves, in order.
pub const SSE_BODY: &str = concat!(
    "data: {\"v\":1,\"seq\":1,\"event\":{\"type\":\"core\",\"core\":{\"type\":\"user_message\",\"text\":\"hello from the journal\"}}}\n",
    "\n",
    ": keep-alive\n",
    "\n",
    "data: {\"v\":1,\"seq\":2,\"event\":{\"type\":\"core\",\"core\":{\"type\":\"assistant_delta\",\"text\":\"hi\"}}}\n",
    "\n",
);

/// The Prometheus text the metrics stub serves: comments, labelled samples
/// and a plain one.
pub const METRICS_BODY: &str = concat!(
    "# HELP smith_sessions_total hosted sessions\n",
    "# TYPE smith_sessions_total counter\n",
    "smith_sessions_total 3\n",
    "smith_judge_total{verdict=\"accept\"} 7\n",
    "smith_judge_total{verdict=\"rework\"} 2\n",
);

pub async fn stub_daemon(recorded: Recorder) -> axum::Router {
    use axum::http::StatusCode;
    use axum::http::header::CONTENT_TYPE;
    use axum::routing::{get, post};

    let events_recorded = recorded.clone();
    let create_recorded = recorded.clone();
    let cancel_recorded = recorded.clone();
    let approvals_recorded = recorded.clone();
    let clearance_recorded = recorded.clone();
    let issue_recorded = recorded.clone();
    let revoke_recorded = recorded.clone();

    axum::Router::new()
        .route(
            "/v1/health",
            get(|| async { axum::Json(serde_json::json!({"ok": true, "protocol": 1})) }),
        )
        .route(
            "/v1/sessions",
            get(|| async {
                axum::Json(serde_json::json!([
                    {
                        "id": "73bd12a6f0c14d9a",
                        "workspace_id": "abc123",
                        "workspace": "demo",
                        "provider": "ollama",
                        "model": "qwen3.8:27b",
                        "busy": false,
                        "created_ms": 1_700_000_000_000u64
                    }
                ]))
            })
            .post(move |body: String| async move {
                create_recorded
                    .lock()
                    .unwrap()
                    .push(format!("POST /v1/sessions {body}"));
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({"session_id": "new-session-1"})),
                )
            }),
        )
        .route(
            "/v1/sessions/{id}/status",
            get(|| async {
                axum::Json(serde_json::json!({
                    "id": "73bd12a6f0c14d9a",
                    "workspace_id": "abc123",
                    "workspace": "demo",
                    "provider": "ollama",
                    "model": "qwen3.8:27b",
                    "busy": true,
                    "executor": "worker",
                    "worker": "gpu-box",
                    "lease_state": "granted"
                }))
            }),
        )
        .route(
            "/v1/sessions/{id}/cancel",
            post(
                move |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    cancel_recorded
                        .lock()
                        .unwrap()
                        .push(format!("POST /v1/sessions/{id}/cancel"));
                    (
                        StatusCode::ACCEPTED,
                        axum::Json(serde_json::json!({"accepted": true})),
                    )
                },
            ),
        )
        .route(
            "/v1/sessions/{id}/events",
            get(move |axum::extract::Path(id): axum::extract::Path<String>,
                      raw: axum::extract::RawQuery| async move {
                let query = raw.0.unwrap_or_default();
                events_recorded
                    .lock()
                    .unwrap()
                    .push(format!("GET /v1/sessions/{id}/events?{query}"));
                ([(CONTENT_TYPE, "text/event-stream")], SSE_BODY)
            }),
        )
        .route(
            "/v1/sessions/{id}/approvals",
            post(move |axum::extract::Path(id): axum::extract::Path<String>,
                       body: String| async move {
                approvals_recorded
                    .lock()
                    .unwrap()
                    .push(format!("POST /v1/sessions/{id}/approvals {body}"));
                (StatusCode::ACCEPTED, axum::Json(serde_json::json!({"accepted": true})))
            }),
        )
        .route(
            "/v1/sessions/{id}/clearance",
            post(move |axum::extract::Path(session_id): axum::extract::Path<String>,
                       body: String| async move {
                clearance_recorded
                    .lock()
                    .unwrap()
                    .push(format!("POST /v1/sessions/{session_id}/clearance {body}"));
                (StatusCode::ACCEPTED, axum::Json(serde_json::json!({"accepted": true})))
            }),
        )
        .route(
            "/v1/workers",
            get(|| async {
                axum::Json(serde_json::json!([
                    {
                        "name": "gpu-box",
                        "id": "worker-1",
                        "status": "active",
                        "capability": {
                            "image": "smith-sandbox:latest",
                            "toolchains": ["cargo 1.85", "node 22"],
                            "cpus": 8,
                            "mem_mb": 32768,
                            "os": "linux"
                        },
                        "load": {"leases": 1, "cpu_percent": 40},
                        "last_seen_ms": 4321
                    }
                ]))
            })
            .post(move |body: String| async move {
                issue_recorded
                    .lock()
                    .unwrap()
                    .push(format!("POST /v1/workers {body}"));
                (StatusCode::OK, axum::Json(serde_json::json!({"enrolment_token": "enrol-abc123"})))
            }),
        )
        .route(
            "/v1/workers/{name}",
            axum::routing::delete(move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                revoke_recorded
                    .lock()
                    .unwrap()
                    .push(format!("DELETE /v1/workers/{name}"));
                (StatusCode::OK, axum::Json(serde_json::json!({"revoked": true})))
            }),
        )
        .route(
            "/v1/repos",
            get(|| async { axum::Json(serde_json::json!(["demo", "second-repo"])) }),
        )
        .route(
            "/v1/metrics",
            get(|| async {
                ([
                    (CONTENT_TYPE, "text/plain; version=0.0.4"),
                ],
                 METRICS_BODY)
            }),
        )
}
