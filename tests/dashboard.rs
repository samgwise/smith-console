//! Route tests for batch 3: the dashboard table, the create/cancel actions
//! (protocol mapping + CSRF), the session view, and the SSE proxy — against
//! the stub daemon in `common`.

mod common;

use std::sync::{Arc, Mutex};

use common::{SSE_BODY, recorder, stub_daemon};
use smith_console::auth::SESSION_COOKIE;
use smith_console::daemon::DaemonClient;
use tower::ServiceExt as _;

struct Harness {
    app: axum::Router,
    cookie: String,
    csrf: String,
    recorded: Arc<Mutex<Vec<String>>>,
}

/// Boot the stub + the console router, log in, and fish the CSRF token out
/// of the dashboard page.
async fn harness() -> Harness {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = recorder();
    tokio::spawn(axum::serve(listener, stub_daemon(recorded.clone()).await).into_future());

    let daemon = Arc::new(DaemonClient::new(
        &format!("127.0.0.1:{port}"),
        "test-token",
    ));
    let app = smith_console::router(daemon, Arc::new("op-pass".to_string()));

    // Log in.
    let login = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body("password=op-pass".to_string())
                .unwrap(),
        )
        .await
        .unwrap();
    let cookie = login.headers()["set-cookie"].to_str().unwrap().to_string();

    // The CSRF token is embedded in the dashboard.
    let index = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/")
                .header("cookie", &cookie)
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(index.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let csrf = String::from_utf8(body.to_vec())
        .unwrap()
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the dashboard embeds the csrf token")
        .to_string();

    Harness {
        app,
        cookie,
        csrf,
        recorded,
    }
}

fn form_request(
    method: &str,
    uri: &str,
    cookie: &str,
    body: String,
) -> axum::http::Request<String> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .unwrap()
}

#[tokio::test]
async fn the_dashboard_renders_session_rows_with_lease_state() {
    let h = harness().await;
    let response = h
        .app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/")
                .header("cookie", &h.cookie)
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("73bd12a6f0c14d9a"), "the session id renders");
    assert!(body.contains("granted"), "the lease state renders: {body}");
}

#[tokio::test]
async fn the_table_fragment_is_served_for_htmx_polling() {
    let h = harness().await;
    let response = h
        .app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/sessions/table")
                .header("cookie", &h.cookie)
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        body.contains("hx-get=\"/sessions/table\""),
        "the fragment re-arms polling: {body}"
    );
    assert!(body.contains("73bd12a6f0c14d9a"));
}

#[tokio::test]
async fn create_maps_the_form_to_the_protocol_call() {
    let h = harness().await;
    let body = format!(
        "csrf={}&workspace=%2Fhome%2Fme%2Fproject&provider=ollama&model=qwen3.8%3A27b",
        h.csrf
    );
    let response = h
        .app
        .clone()
        .oneshot(form_request("POST", "/sessions/create", &h.cookie, body))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/sessions/new-session-1");

    let recorded = h.recorded.lock().unwrap();
    let hit = recorded
        .iter()
        .find(|line| line.starts_with("POST /v1/sessions "))
        .expect("the create reached the daemon");
    let json: serde_json::Value =
        serde_json::from_str(hit.trim_start_matches("POST /v1/sessions ")).unwrap();
    assert_eq!(json["workspace"], "/home/me/project");
    assert_eq!(json["provider"], "ollama");
    assert_eq!(json["model"], "qwen3.8:27b");
}

#[tokio::test]
async fn create_rejects_a_post_without_a_valid_csrf() {
    let h = harness().await;
    let response = h
        .app
        .clone()
        .oneshot(form_request(
            "POST",
            "/sessions/create",
            &h.cookie,
            "csrf=foreign&workspace=%2Ftmp".to_string(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_session_view_renders_the_status_header() {
    let h = harness().await;
    let response = h
        .app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/sessions/73bd12a6f0c14d9a")
                .header("cookie", &h.cookie)
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("gpu-box"), "the worker renders: {body}");
    assert!(body.contains("lease: granted"), "the lease renders: {body}");
    assert!(body.contains("transcript.js"), "the renderer is loaded");
    assert!(body.contains("data-session=\"73bd12a6f0c14d9a\""));
}

#[tokio::test]
async fn the_sse_proxy_streams_verbatim_and_forwards_since() {
    let h = harness().await;
    let response = h
        .app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/sessions/73bd12a6f0c14d9a/events?since=7")
                .header("cookie", &h.cookie)
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");

    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        body, SSE_BODY,
        "the browser sees exactly what the daemon sent"
    );

    let recorded = h.recorded.lock().unwrap();
    assert!(
        recorded.iter().any(|line| line.contains("/events?since=7")),
        "the replay point reached the daemon: {recorded:?}"
    );
}

#[tokio::test]
async fn cancel_maps_the_form_to_the_protocol_call_and_needs_csrf() {
    let h = harness().await;

    // Without a valid CSRF token: 403, nothing reaches the daemon.
    let rejected = h
        .app
        .clone()
        .oneshot(form_request(
            "POST",
            "/sessions/73bd12a6f0c14d9a/cancel",
            &h.cookie,
            "csrf=foreign".to_string(),
        ))
        .await
        .unwrap();
    assert_eq!(rejected.status(), axum::http::StatusCode::FORBIDDEN);
    assert!(
        h.recorded.lock().unwrap().is_empty(),
        "no protocol call was made"
    );

    // With the token: 303 back to the session and the daemon was hit.
    let good = h
        .app
        .clone()
        .oneshot(form_request(
            "POST",
            "/sessions/73bd12a6f0c14d9a/cancel",
            &h.cookie,
            format!("csrf={}", h.csrf),
        ))
        .await
        .unwrap();
    assert_eq!(good.status(), axum::http::StatusCode::SEE_OTHER);
    assert_eq!(good.headers()["location"], "/sessions/73bd12a6f0c14d9a",);
    let recorded = h.recorded.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|line| line == "POST /v1/sessions/73bd12a6f0c14d9a/cancel"),
        "{recorded:?}"
    );
}

#[tokio::test]
async fn the_session_pages_are_behind_the_login() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = recorder();
    tokio::spawn(axum::serve(listener, stub_daemon(recorded).await).into_future());
    let daemon = Arc::new(DaemonClient::new(&format!("127.0.0.1:{port}"), "tok"));
    let app = smith_console::router(daemon, Arc::new("op-pass".to_string()));

    for uri in ["/sessions/table", "/sessions/73bd12a6f0c14d9a"] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .body(String::new())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SEE_OTHER,
            "{uri}"
        );
        assert_eq!(response.headers()["location"], "/login");
    }
}

#[tokio::test]
async fn the_cookie_name_is_untouched() {
    // A tripwire against renaming the cookie by accident (auth_flow depends
    // on it too, but this documents the contract).
    assert_eq!(SESSION_COOKIE, "console_session");
}
