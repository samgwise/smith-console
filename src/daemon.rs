//! The daemon-side client: a hand-rolled speaker of smith's frozen v1
//! protocol (docs/SERVE_PROTOCOL.md). The shapes here are coded against the
//! protocol document, not against smith's own crates — the protocol is the
//! abstraction seam, so a future serialisation change is a daemon-side
//! concern this module re-implements, not an API break that cascades.

use anyhow::Context as _;

/// The base URL: a host[:port] or http(s):// URL (scheme-aware like
/// smith-protocol's own parser; default http).
pub struct DaemonClient {
    base_url: String,
    token: String,
    client: reqwest::Client,
}

/// One row of `GET /v1/sessions` (the documented `SessionSummary` shape).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub workspace_id: String,
    pub workspace: String,
    pub provider: String,
    pub model: String,
    pub busy: bool,
    pub created_ms: u64,
}

/// `GET /v1/sessions/:id/status` — the fields the console renders. The
/// M14/M15 extensions (`executor`, `worker`, `lease_state`) are absent on
/// local-mode sessions, so every extension is optional.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct SessionStatus {
    pub id: String,
    pub workspace: String,
    pub provider: String,
    pub model: String,
    pub busy: bool,
    pub executor: Option<String>,
    pub worker: Option<String>,
    pub lease_state: Option<String>,
}

impl DaemonClient {
    pub fn new(target: &str, token: &str) -> Self {
        let base_url = normalise_target(target);
        Self {
            base_url,
            token: token.to_string(),
            client: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("a reqwest client with a connect timeout"),
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
    }

    /// `GET /v1/health` — the daemon's liveness probe.
    pub async fn health(&self) -> anyhow::Result<()> {
        let response = self
            .get("/v1/health")
            .send()
            .await
            .context("daemon unreachable")?;
        anyhow::ensure!(
            response.status().is_success(),
            "daemon health returned {}",
            response.status()
        );
        Ok(())
    }

    /// `GET /v1/sessions` — every hosted session's summary.
    pub async fn sessions(&self) -> anyhow::Result<Vec<SessionSummary>> {
        let response = self
            .get("/v1/sessions")
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "daemon sessions returned {status}: {}",
            body
        );
        serde_json::from_str(&body).context("malformed sessions reply")
    }

    /// `GET /v1/sessions/:id/status` — one session's live status.
    pub async fn status(&self, session_id: &str) -> anyhow::Result<SessionStatus> {
        let response = self
            .get(&format!("/v1/sessions/{session_id}/status"))
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "daemon status returned {status}: {}",
            body
        );
        serde_json::from_str(&body).context("malformed status reply")
    }

    /// `POST /v1/sessions` — create a session. Long call: the sandbox (and
    /// sidecar) start here. Empty provider/model are omitted so the daemon
    /// applies its own defaults.
    pub async fn create_session(
        &self,
        workspace: &str,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> anyhow::Result<String> {
        // Blank fields are omitted entirely (not null) so the daemon
        // applies its own defaults.
        let mut body = serde_json::Map::new();
        body.insert("workspace".into(), serde_json::Value::from(workspace));
        if let Some(provider) = provider.map(str::trim).filter(|p| !p.is_empty()) {
            body.insert("provider".into(), serde_json::Value::from(provider));
        }
        if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
            body.insert("model".into(), serde_json::Value::from(model));
        }
        let body = serde_json::Value::Object(body);
        let response = self
            .post("/v1/sessions")
            .json(&body)
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        let text = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "daemon session create returned {status}: {text}"
        );
        let reply: serde_json::Value =
            serde_json::from_str(&text).context("malformed session-create reply")?;
        let id = reply
            .get("session_id")
            .and_then(|v| v.as_str())
            .context("session-create reply has no session_id")?;
        Ok(id.to_string())
    }

    /// `POST /v1/sessions/:id/cancel` — cancel the in-flight turn.
    pub async fn cancel_turn(&self, session_id: &str) -> anyhow::Result<()> {
        let response = self
            .post(&format!("/v1/sessions/{session_id}/cancel"))
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "daemon cancel returned {status}");
        Ok(())
    }

    /// `GET /v1/sessions/:id/events?since=seq` — the session's SSE stream.
    /// Returns the raw response so the console can proxy the byte stream
    /// verbatim (envelopes, heartbeats and all).
    pub async fn session_events(
        &self,
        session_id: &str,
        since: Option<u64>,
    ) -> anyhow::Result<reqwest::Response> {
        let mut request = self.get(&format!("/v1/sessions/{session_id}/events"));
        if let Some(since) = since {
            request = request.query(&[("since", since)]);
        }
        let response = request.send().await.context("daemon unreachable")?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "daemon events returned {status}");
        Ok(response)
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
    }
}

/// Accept `host[:port]` or a full http(s):// URL; default the scheme to
/// http and the port to smith's 9240.
fn normalise_target(target: &str) -> String {
    let trimmed = target.trim().trim_end_matches('/');
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let authority = rest.split('/').next().unwrap_or(rest);
        return format!(
            "{}://{}",
            if trimmed.starts_with("https") {
                "https"
            } else {
                "http"
            },
            authority
        );
    }
    // Bare host[:port]: default the port to smith's serve port.
    if trimmed.contains(':') {
        format!("http://{trimmed}")
    } else {
        format!("http://{trimmed}:9240")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_normalise_to_scheme_and_authority() {
        assert_eq!(normalise_target("127.0.0.1:9240"), "http://127.0.0.1:9240");
        assert_eq!(normalise_target("gpu-box"), "http://gpu-box:9240");
        assert_eq!(
            normalise_target("https://smith.example.com:9443"),
            "https://smith.example.com:9443"
        );
        assert_eq!(
            normalise_target("http://10.0.0.5:9240/"),
            "http://10.0.0.5:9240"
        );
    }
}
