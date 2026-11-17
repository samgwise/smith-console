//! Contract tests: the `DaemonClient` against a stub daemon serving the
//! recorded protocol shapes from docs/SERVE_PROTOCOL.md. The console never
//! talks to a real smith in unit tests; the stub IS the protocol contract.

mod common;

use common::{SSE_BODY, recorder, stub_daemon};
use smith_console::daemon::DaemonClient;
use std::sync::Arc;

/// Boot the stub and hand back a client pointed at it (plus the recorder).
async fn with_stub() -> (DaemonClient, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = recorder();
    tokio::spawn(axum::serve(listener, stub_daemon(recorded.clone()).await).into_future());
    (
        DaemonClient::new(&format!("127.0.0.1:{port}"), "test-token"),
        recorded,
    )
}

#[tokio::test]
async fn health_and_sessions_speak_the_documented_shapes() {
    let (client, _recorded) = with_stub().await;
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

#[tokio::test]
async fn status_parses_the_m14_extension_fields() {
    let (client, _recorded) = with_stub().await;
    let status = client
        .status("73bd12a6f0c14d9a")
        .await
        .expect("status round-trips");
    assert_eq!(status.executor.as_deref(), Some("worker"));
    assert_eq!(status.worker.as_deref(), Some("gpu-box"));
    assert_eq!(status.lease_state.as_deref(), Some("granted"));
    assert!(status.busy);
}

#[tokio::test]
async fn create_session_omits_blank_fields_and_parses_the_reply() {
    let (client, recorded) = with_stub().await;

    // Blanks omitted: the daemon applies its own defaults.
    let id = client
        .create_session("/home/me/project", Some("  "), None)
        .await
        .expect("create round-trips");
    assert_eq!(id, "new-session-1");

    let recorded = recorded.lock().unwrap();
    let hit = recorded
        .iter()
        .find(|line| line.starts_with("POST /v1/sessions "))
        .expect("the create reached the daemon");
    let body = hit.trim_start_matches("POST /v1/sessions ");
    let json: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(json["workspace"], "/home/me/project");
    assert!(
        json.get("provider").is_none(),
        "blank provider is omitted: {json}"
    );
    assert!(
        json.get("model").is_none(),
        "absent model stays absent: {json}"
    );
}

#[tokio::test]
async fn create_session_sends_explicit_provider_and_model() {
    let (client, recorded) = with_stub().await;
    client
        .create_session("/home/me/project", Some("ollama"), Some("qwen3.8:27b"))
        .await
        .unwrap();
    let recorded = recorded.lock().unwrap();
    let hit = recorded
        .iter()
        .find(|line| line.starts_with("POST /v1/sessions "))
        .unwrap();
    let json: serde_json::Value =
        serde_json::from_str(hit.trim_start_matches("POST /v1/sessions ")).unwrap();
    assert_eq!(json["provider"], "ollama");
    assert_eq!(json["model"], "qwen3.8:27b");
}

#[tokio::test]
async fn cancel_turn_hits_the_documented_route() {
    let (client, recorded) = with_stub().await;
    client.cancel_turn("73bd12a6f0c14d9a").await.unwrap();
    let recorded = recorded.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|line| line == "POST /v1/sessions/73bd12a6f0c14d9a/cancel"),
        "{recorded:?}"
    );
}

#[tokio::test]
async fn events_stream_bytes_arrive_verbatim_in_order() {
    let (client, recorded) = with_stub().await;
    let response = client
        .session_events("73bd12a6f0c14d9a", Some(7))
        .await
        .expect("the stream opens");

    let bytes = response.bytes().await.unwrap();
    assert_eq!(
        bytes, SSE_BODY,
        "the proxy sees exactly what the daemon sent"
    );

    // The ?since= replay parameter reached the daemon.
    let recorded = recorded.lock().unwrap();
    assert!(
        recorded.iter().any(|line| line.contains("/events?since=7")),
        "{recorded:?}"
    );
}
