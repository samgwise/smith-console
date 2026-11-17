//! Contract tests: the `DaemonClient` against a stub daemon serving the
//! recorded protocol shapes from docs/SERVE_PROTOCOL.md. The console never
//! talks to a real smith in unit tests; the stub IS the protocol contract.

use axum::Json;
use smith_console::daemon::DaemonClient;

/// A stub `smith serve`: the documented shapes, served from a table.
async fn stub_daemon() -> axum::Router {
    use axum::routing::get;
    axum::Router::new()
        .route(
            "/v1/health",
            get(|| async { Json(serde_json::json!({"ok": true, "protocol": 1})) }),
        )
        .route(
            "/v1/sessions",
            get(|| async {
                Json(serde_json::json!([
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
            }),
        )
}

#[tokio::test]
async fn health_and_sessions_speak_the_documented_shapes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(axum::serve(listener, stub_daemon().await).into_future());

    let client = DaemonClient::new(&format!("127.0.0.1:{port}"), "test-token");
    client.health().await.expect("health round-trips");

    let sessions = client.sessions().await.expect("sessions round-trip");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "73bd12a6f0c14d9a");
    assert_eq!(sessions[0].provider, "ollama");
    assert!(!sessions[0].busy);
}

#[tokio::test]
async fn a_wrong_token_surfaces_the_daemons_401() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // A daemon that rejects every bearer.
    let app = axum::Router::new().route(
        "/v1/health",
        axum::routing::get(|| async { (axum::http::StatusCode::UNAUTHORIZED, "nope") }),
    );
    tokio::spawn(axum::serve(listener, app).into_future());

    let client = DaemonClient::new(&format!("127.0.0.1:{port}"), "wrong-token");
    let err = client.health().await.unwrap_err();
    assert!(err.to_string().contains("401"), "{err}");
}

#[tokio::test]
async fn an_unreachable_daemon_reports_clearly() {
    // Port 1 on loopback: nothing listens there (and binding it needs root).
    let client = DaemonClient::new("127.0.0.1:1", "tok");
    let err = client.health().await.unwrap_err();
    assert!(err.to_string().contains("daemon unreachable"), "{err}");
}
