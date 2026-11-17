// Approvals and clearance decisions: two Alpine components fed by the
// transcript renderer's window events. The POSTs go to the console (cookie
// auth + CSRF); the daemon token never reaches the browser.
(function () {
  "use strict";

  window.approvalModal = function () {
    return {
      pending: null, // {call_id, detail} while an approval is open
      open(request) {
        this.pending = request;
      },
      close() {
        this.pending = null;
      },
      async decide(decision) {
        var request = this.pending;
        if (!request) return;
        var root = this.$el.closest("[data-session]");
        var body = new URLSearchParams({
          csrf: root.dataset.csrf,
          decision: decision,
          call_id: request.call_id || "",
        });
        await fetch("/sessions/" + root.dataset.session + "/approvals", {
          method: "POST",
          body: body,
        });
        // First decision wins; the modal closes on the decision either way.
        this.close();
      },
    };
  };

  window.clearanceBanner = function () {
    return {
      pending: null, // {id, host} while a clearance is open
      open(request) {
        this.pending = request;
      },
      close() {
        this.pending = null;
      },
      async decide(decision) {
        var request = this.pending;
        if (!request) return;
        var root = this.$el.closest("[data-session]");
        var body = new URLSearchParams({
          csrf: root.dataset.csrf,
          id: request.id || "",
          decision: decision,
        });
        await fetch("/sessions/" + root.dataset.session + "/clearance", {
          method: "POST",
          body: body,
        });
        this.close();
      },
    };
  };
})();
