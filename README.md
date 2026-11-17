# smith-console

A web console for a [`smith serve`](https://github.com/samgwise/smith)
daemon: sessions, live transcripts, approvals, clearance decisions, fleet
and metrics — in a browser.

## Architecture

A **backend-for-frontend speaking smith's frozen v1 protocol** and nothing
else (`docs/SERVE_PROTOCOL.md` in the smith repo):

```
browser ──HTML/htmx/Alpine── smith-console ──JSON + SSE (v1 protocol)── smith serve
```

- The console renders server-side HTML (askama templates) with htmx partial
  swaps and Alpine.js for local interactivity. htmx + Alpine are **vendored
  files** — there is **no npm/node/vite build step** anywhere in this repo.
- The daemon side is a hand-rolled client coded against the protocol
  document, not against smith's own crates. The protocol is the abstraction
  seam: if smith's serialisation changes (say, to msgpack or another binary
  framing), this client is re-implemented in place and nothing above the
  `daemon` module notices — smith's repo never sees the UI stack either.
- The console holds the daemon's bearer token server-side; the browser only
  ever sees its own session cookie.
- Session event streams (`/v1/sessions/:id/events` with `?since=` replay)
  are proxied through the console, so the browser's `EventSource`
  authenticates with its cookie.

## Running

```sh
# A daemon must be up (in the smith repo):
smith serve

# The console (token via flag, env or the daemon's token file):
smith-console --bind 127.0.0.1:9250 \
  --daemon-url 127.0.0.1:9240 \
  --daemon-token <token> \
  --operator-password <password>   # or: SMITH_DAEMON_TOKEN / SMITH_DAEMON_URL
                                   #     SMITH_CONSOLE_PASSWORD
```

Then open `http://127.0.0.1:9250` and sign in with the operator password.

## Smoke test against a real daemon

The unit tests run against a stub daemon; the one manual check is this
walkthrough, which needs `smith serve` and (for the fleet page) a worker:

1. `smith serve`, then start the console as above and sign in.
2. Create a session from the dashboard (`New session` → a workspace path on
   the daemon host); the sandbox start is the long part of the POST.
3. Prompt it (`smith attach <id>`); the transcript should stream live in
   the browser, deltas and tool calls included, with the dashboard row
   flipping to *busy* within a poll.
4. When a command needs approval, the modal opens in the browser — answer
   it there (`smith attach` sees "approved elsewhere").
5. Trigger an out-of-allowlist fetch and answer the egress-clearance
   banner the same way.
6. Reload the page mid-turn: the transcript replays from the journal
   (`?since=`), no duplicates.
7. On the fleet page, issue an enrolment token, enrol a worker, see it
   appear; revoke it and watch its leases drop.
8. `/metrics` should render the daemon's Prometheus text.

## Development

```sh
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

CI (`.github/workflows/rust.yml`) runs lint + tests on ubuntu and windows.
