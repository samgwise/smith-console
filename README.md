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
  --daemon-token <token>        # or: SMITH_DAEMON_TOKEN / SMITH_DAEMON_URL
```

Then open `http://127.0.0.1:9250`.

## Development

```sh
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

CI (`.github/workflows/rust.yml`) runs lint + tests on ubuntu and windows.
