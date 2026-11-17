//! The auth flow over the real router: login sets a cookie, the dashboard
//! requires it, and logout is CSRF-checked.

use std::sync::Arc;

use smith_console::auth::SESSION_COOKIE;
use smith_console::daemon::DaemonClient;
use tower::ServiceExt as _;

fn app() -> axum::Router {
    let daemon = Arc::new(DaemonClient::new("127.0.0.1:1", "tok"));
    smith_console::router(daemon, Arc::new("op-pass".to_string()))
}

#[tokio::test]
async fn the_dashboard_redirects_unauthenticated_browsers_to_login() {
    let response = app()
        .oneshot(
            axum::http::Request::builder()
                .uri("/")
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers()["location"],
        "/login",
        "unauthenticated requests land on the login page"
    );
}

#[tokio::test]
async fn login_rejects_a_wrong_password_and_sets_a_cookie_on_success() {
    let app = app();

    let wrong = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body("password=not-the-password".to_string())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong.status(), axum::http::StatusCode::UNAUTHORIZED);
    assert!(
        wrong.headers().get("set-cookie").is_none(),
        "no session for a wrong password"
    );

    let good = app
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
    assert_eq!(good.status(), axum::http::StatusCode::SEE_OTHER);
    let cookie = good
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("a session cookie is set")
        .to_string();
    assert!(
        cookie.starts_with(&format!("{SESSION_COOKIE}=")),
        "{cookie}"
    );
    assert!(cookie.contains("HttpOnly"), "{cookie}");
}

#[tokio::test]
async fn logout_is_csrf_checked_and_clears_the_session() {
    let app = app();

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
    let token = cookie
        .split(';')
        .next()
        .unwrap()
        .split('=')
        .nth(1)
        .unwrap()
        .to_string();

    // Logout with a WRONG csrf → 403, session stays live.
    let bad = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body("csrf=wrong".to_string())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), axum::http::StatusCode::FORBIDDEN);

    // Extract the real csrf: the index page (with the session) embeds it.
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
    assert_eq!(index.status(), axum::http::StatusCode::OK);
    let body = String::from_utf8(
        axum::body::to_bytes(index.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let csrf = body
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the index embeds the csrf token")
        .to_string();

    // Logout with the right csrf → 303 and the session dies.
    let good = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(format!("csrf={csrf}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(good.status(), axum::http::StatusCode::SEE_OTHER);
    let cleared = good.headers()["set-cookie"].to_str().unwrap();
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(
        cleared.starts_with(&format!("{SESSION_COOKIE}=;")),
        "{cleared}"
    );

    // The old cookie no longer opens the dashboard.
    let after = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/")
                .header("cookie", &format!("{SESSION_COOKIE}={token}"))
                .body(String::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        after.status(),
        axum::http::StatusCode::SEE_OTHER,
        "the session is dead"
    );
}
