//! Operator auth (Phase A): one operator password → a random session
//! cookie, held in an in-memory store (a restart means re-login). Every
//! mutating form carries a per-session CSRF token. Per-client identities and
//! scopes are Phase B (they need daemon-side design first).

use std::collections::HashSet;
use std::sync::Mutex;

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};

pub const SESSION_COOKIE: &str = "console_session";

/// The live sessions: cookie token → its CSRF token.
#[derive(Default)]
pub struct SessionStore {
    sessions: Mutex<HashSet<String>>,
    csrf_by_session: Mutex<std::collections::HashMap<String, String>>,
}

/// Constant-time byte-string equality (no early exit on a mismatch).
fn tokens_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl SessionStore {
    /// Verify the operator password (constant time).
    pub fn check_password(&self, password: &str, operator_password: &str) -> bool {
        tokens_equal(password, operator_password)
    }

    /// Create a session; returns (cookie token, csrf token).
    pub fn create(&self) -> (String, String) {
        let token = random_token();
        let csrf = random_token();
        self.sessions
            .lock()
            .expect("session mutex poisoned")
            .insert(token.clone());
        self.csrf_by_session
            .lock()
            .expect("csrf mutex poisoned")
            .insert(token.clone(), csrf.clone());
        (token, csrf)
    }

    /// Whether a cookie token is a live session.
    pub fn is_live(&self, token: &str) -> bool {
        self.sessions
            .lock()
            .expect("session mutex poisoned")
            .contains(token)
    }

    /// The CSRF token for a live session.
    pub fn csrf_of(&self, token: &str) -> Option<String> {
        self.csrf_by_session
            .lock()
            .expect("csrf mutex poisoned")
            .get(token)
            .cloned()
    }

    /// Whether (session, csrf) is a valid pair for a mutating request.
    pub fn csrf_ok(&self, token: &str, csrf: &str) -> bool {
        self.is_live(token)
            && self
                .csrf_of(token)
                .is_some_and(|expected| tokens_equal(csrf, &expected))
    }

    /// End a session.
    pub fn remove(&self, token: &str) {
        self.sessions
            .lock()
            .expect("session mutex poisoned")
            .remove(token);
        self.csrf_by_session
            .lock()
            .expect("csrf mutex poisoned")
            .remove(token);
    }
}

fn random_token() -> String {
    // Two UUIDv4s (122 bits of randomness each) — plenty for a session
    // token, and no extra dependency.
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// The session cookie's token from the request's `Cookie` headers, if any.
pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(axum::http::header::COOKIE) {
        let value = value.to_str().ok()?;
        for pair in value.split(';') {
            let pair = pair.trim();
            if let Some(token) = pair.strip_prefix(&format!("{SESSION_COOKIE}=")) {
                return Some(token.to_string());
            }
        }
    }
    None
}

/// A redirect to the login page (for unauthenticated browser requests).
pub fn login_redirect() -> Response {
    Redirect::to("/login").into_response()
}

/// A 401 for the login form's wrong-password reply.
pub fn unauthorised() -> Response {
    (StatusCode::UNAUTHORIZED, "wrong operator password").into_response()
}

/// The `Set-Cookie` header for a fresh session (HttpOnly, SameSite=Lax).
pub fn session_cookie_header(token: &str) -> String {
    format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_created_checked_and_removed() {
        let store = SessionStore::default();
        assert!(!store.is_live("nope"));

        let (token, csrf) = store.create();
        assert!(store.is_live(&token));
        assert!(store.csrf_of(&token).is_some());
        assert!(store.csrf_ok(&token, &csrf));
        assert!(!store.csrf_ok(&token, "wrong-csrf"));
        assert!(!store.csrf_ok("other-session", &csrf));

        store.remove(&token);
        assert!(!store.is_live(&token));
        assert!(store.csrf_of(&token).is_none());
    }

    #[test]
    fn password_check_is_exact_and_constant_time_shaped() {
        let store = SessionStore::default();
        assert!(store.check_password("op-pass", "op-pass"));
        assert!(!store.check_password("op-pas", "op-pass"));
        assert!(!store.check_password("op-passw", "op-pass"));
        assert!(!store.check_password("", "op-pass"));
    }

    #[test]
    fn cookies_are_parsed_from_the_header() {
        let mut headers = HeaderMap::new();
        assert!(session_cookie(&headers).is_none());
        headers.insert(
            axum::http::header::COOKIE,
            "other=1; console_session=abc123".parse().unwrap(),
        );
        assert_eq!(session_cookie(&headers).as_deref(), Some("abc123"));
    }
}
