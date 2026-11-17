// The session transcript: a vanilla EventSource over the console's SSE
// proxy, rendering the documented v1 wire events into the transcript pane.
// No framework, no build step — plain DOM.
(function () {
  "use strict";

  var pane = document.getElementById("transcript");
  if (!pane) return;
  var sessionId = pane.dataset.session;
  if (!sessionId) return;

  var statusBar = document.getElementById("session-status");
  var seen = {};      // seq → true (replay and live can overlap)
  var lastSeq = 0;    // reconnection point (?since=)
  var live = null;    // the assistant block deltas append into
  var toolLines = {}; // call_id → tool line element
  var execBlocks = {}; // exec_id → <pre> element
  var deltasThisTurn = false; // suppress the trailing assistant_message

  // Scroll-pin: only chase the bottom while the operator is already there.
  var pinned = true;
  pane.addEventListener("scroll", function () {
    pinned = pane.scrollHeight - pane.scrollTop - pane.clientHeight < 24;
  });
  function scrollBottom() {
    if (pinned) pane.scrollTop = pane.scrollHeight;
  }

  function el(tag, cls, text) {
    var node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function endLive() {
    live = null;
    deltasThisTurn = false;
  }

  // The live assistant block: deltas append into it.
  function assistantBlock() {
    if (!live) {
      live = el("div", "msg assistant");
      pane.appendChild(live);
    }
    return live;
  }

  function core(coreEvent) {
    switch (coreEvent.type) {
      case "assistant_delta":
        assistantBlock().appendChild(document.createTextNode(coreEvent.text));
        deltasThisTurn = true;
        break;
      case "assistant_message":
        // The final full message; skip it when the deltas already drew it.
        if (!deltasThisTurn) {
          endLive();
          pane.appendChild(el("div", "msg assistant", coreEvent.text));
        }
        break;
      case "user_message":
        endLive();
        pane.appendChild(el("div", "msg user", coreEvent.text));
        break;
      case "tool_started": {
        endLive();
        var line = el("div", "tool pending", "⚙ " + coreEvent.name + " — " + coreEvent.detail);
        toolLines[coreEvent.call_id] = line;
        pane.appendChild(line);
        break;
      }
      case "tool_finished": {
        var finished = toolLines[coreEvent.call_id];
        if (finished) {
          finished.classList.remove("pending");
          finished.classList.add(coreEvent.ok ? "ok" : "failed");
          finished.textContent =
            (coreEvent.ok ? "✓ " : "✗ ") + coreEvent.name + " — " + coreEvent.summary;
        }
        break;
      }
      case "approval_requested":
        endLive();
        pane.appendChild(el(
          "div",
          "approval",
          "⏸ approval requested: " + coreEvent.detail + " (call " + coreEvent.call_id + ")"
        ));
        // The modal lives outside the pane; it decides.
        window.dispatchEvent(
          new CustomEvent("smith:approval", {
            detail: { call_id: coreEvent.call_id, detail: coreEvent.detail },
          })
        );
        break;
      case "usage":
        pane.appendChild(el("div", "notice", "usage: " + JSON.stringify(coreEvent.usage)));
        break;
      case "compacted":
        pane.appendChild(el(
          "div",
          "notice",
          "compacted " + coreEvent.messages + " messages: " + coreEvent.summary
        ));
        break;
      case "notice":
        endLive();
        pane.appendChild(el("div", "notice", coreEvent.text));
        break;
      case "turn_completed":
      case "turn_cancelled":
        endLive();
        pane.appendChild(el(
          "div",
          "turn-end" + (coreEvent.type === "turn_cancelled" ? " cancelled" : ""),
          coreEvent.type === "turn_completed" ? "— turn completed —" : "— turn cancelled —"
        ));
        break;
      case "error":
        endLive();
        pane.appendChild(el("div", "error", "error: " + coreEvent.message));
        break;
    }
  }

  function statusUpdate(status) {
    // Replace the status bar's text with the fresh picture.
    if (!statusBar) return;
    var lease = status.executor ? (status.lease_state || "worker") : "local";
    var bits = [
      status.workspace,
      status.provider + "/" + status.model,
      status.busy ? "busy" : "idle",
      "lease: " + lease,
    ];
    if (status.worker) bits.push("worker: " + status.worker);
    statusBar.querySelectorAll("span").forEach(function (span) { span.remove(); });
    bits.forEach(function (bit) { statusBar.appendChild(el("span", null, bit)); });
  }

  function wireEvent(event) {
    switch (event.type) {
      case "core":
        core(event.core || {});
        break;
      case "status":
        statusUpdate(event.status || {});
        break;
      case "clearance_requested":
        pane.appendChild(el(
          "div",
          "approval",
          "🌐 clearance requested: " + event.clearance_requested.id + " → " +
            event.clearance_requested.host
        ));
        window.dispatchEvent(
          new CustomEvent("smith:clearance", {
            detail: {
              id: event.clearance_requested.id,
              host: event.clearance_requested.host,
            },
          })
        );
        break;
      case "approval_decided":
        pane.appendChild(el("div", "notice", "approval decided: " + event.approval_decided.decision));
        window.dispatchEvent(new CustomEvent("smith:approval-decided"));
        break;
      case "exec_output": {
        var out = event.exec_output || {};
        var key = out.exec_id || "?";
        if (!execBlocks[key]) {
          execBlocks[key] = el("pre", "exec-output");
          pane.appendChild(execBlocks[key]);
        }
        if (out.is_stderr) execBlocks[key].classList.add("stderr");
        execBlocks[key].appendChild(document.createTextNode(out.text || ""));
        break;
      }
      case "orchestration": {
        var orch = event.orchestration || {};
        pane.appendChild(el(
          "div",
          "notice",
          "orchestration: " + orch.kind + " (child " + orch.child + ") " + (orch.detail || "")
        ));
        break;
      }
    }
  }

  function connect() {
    var url = "/sessions/" + sessionId + "/events";
    if (lastSeq) url += "?since=" + lastSeq; // replay covers the gap
    var source = new EventSource(url);

    source.onmessage = function (message) {
      var envelope;
      try {
        envelope = JSON.parse(message.data);
      } catch (e) {
        return; // a comment or malformed line — skip it
      }
      if (typeof envelope.seq === "number") {
        if (seen[envelope.seq]) return;
        seen[envelope.seq] = true;
        if (envelope.seq > lastSeq) lastSeq = envelope.seq;
      }
      if (envelope.event) {
        wireEvent(envelope.event);
        scrollBottom();
      }
    };

    source.onerror = function () {
      source.close();
      // The daemon journalls; reconnecting with since=lastSeq replays
      // exactly what we missed. Back off gently.
      setTimeout(connect, 1500);
    };
  }

  connect();
})();
