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

/// A worker's capability heartbeat (`smith-protocol`'s `Capability`).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Capability {
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub toolchains: Vec<String>,
    #[serde(default)]
    pub cpus: u32,
    #[serde(default)]
    pub mem_mb: u64,
    #[serde(default)]
    pub os: String,
}

/// A worker's load heartbeat (`smith-protocol`'s `Load`).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Load {
    #[serde(default)]
    pub leases: u32,
    #[serde(default)]
    pub cpu_percent: u32,
}

/// One row of `GET /v1/workers` (the documented `WorkerSummary` shape).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct WorkerSummary {
    pub name: String,
    pub id: String,
    pub status: String,
    pub capability: Capability,
    pub load: Load,
    pub last_seen_ms: u64,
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

    /// `POST /v1/sessions/:id/approvals` — deliver an approval decision
    /// (`allow_once`|`allow_always`|`deny`). The `call_id` correlates with
    /// the client that asked and is echoed in `approval_decided`.
    pub async fn decide_approval(
        &self,
        session_id: &str,
        decision: &str,
        call_id: Option<&str>,
    ) -> anyhow::Result<()> {
        // An empty call_id is omitted (timeout-denies echo ""; the console
        // never sends one).
        let mut body = serde_json::Map::new();
        body.insert("decision".into(), serde_json::Value::from(decision));
        if let Some(call_id) = call_id.filter(|c| !c.is_empty()) {
            body.insert("call_id".into(), serde_json::Value::from(call_id));
        }
        let response = self
            .post(&format!("/v1/sessions/{session_id}/approvals"))
            .json(&serde_json::Value::Object(body))
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "daemon approvals returned {status}");
        Ok(())
    }

    /// `POST /v1/sessions/:id/clearance` — an egress clearance decision,
    /// forwarded by the daemon to the sidecar's control API.
    pub async fn decide_clearance(
        &self,
        session_id: &str,
        clearance_id: &str,
        decision: &str,
    ) -> anyhow::Result<()> {
        let body = serde_json::json!({ "id": clearance_id, "decision": decision });
        let response = self
            .post(&format!("/v1/sessions/{session_id}/clearance"))
            .json(&body)
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "daemon clearance returned {status}");
        Ok(())
    }

    /// `GET /v1/workers` — the fleet registry's rows.
    pub async fn workers(&self) -> anyhow::Result<Vec<WorkerSummary>> {
        let response = self
            .get("/v1/workers")
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "daemon workers returned {status}: {}",
            body
        );
        serde_json::from_str(&body).context("malformed workers reply")
    }

    /// `POST /v1/workers {name}` — mint a one-time enrolment token.
    pub async fn issue_enrolment(&self, name: &str) -> anyhow::Result<String> {
        let response = self
            .post("/v1/workers")
            .json(&serde_json::json!({ "name": name }))
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "daemon worker issue returned {status}: {body}"
        );
        let reply: serde_json::Value =
            serde_json::from_str(&body).context("malformed worker-issue reply")?;
        reply
            .get("enrolment_token")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .context("worker-issue reply has no enrolment_token")
    }

    /// `DELETE /v1/workers/:name` — revoke a worker (its leases are lost).
    pub async fn revoke_worker(&self, name: &str) -> anyhow::Result<()> {
        let response = self
            .client
            .delete(format!("{}/v1/workers/{name}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "daemon revoke returned {status}");
        Ok(())
    }

    /// `GET /v1/repos` — the forge's hosted repo names.
    pub async fn repos(&self) -> anyhow::Result<Vec<String>> {
        let response = self
            .get("/v1/repos")
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "daemon repos returned {status}: {}",
            body
        );
        serde_json::from_str(&body).context("malformed repos reply")
    }

    /// `GET /v1/metrics` — the Prometheus text (rendered verbatim by the
    /// caller; parsed into rows for the metrics page).
    pub async fn metrics(&self) -> anyhow::Result<String> {
        let response = self
            .get("/v1/metrics")
            .send()
            .await
            .context("daemon unreachable")?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "daemon metrics returned {status}");
        response.text().await.context("reading the metrics body")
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
