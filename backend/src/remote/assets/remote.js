(function () {
  "use strict";

  const $ = (id) => document.getElementById(id);
  const state = {
    device: null,
    computer: null,
    activeSessionId: null,
    eventSource: null,
    pairPollTimer: null,
  };

  function show(el, visible) {
    if (!el) return;
    el.classList.toggle("hidden", !visible);
  }

  function setBanner(text, isError) {
    const el = $("status-banner");
    if (!text) {
      show(el, false);
      el.textContent = "";
      return;
    }
    el.textContent = text;
    el.className = isError ? "card error" : "card muted";
    show(el, true);
  }

  async function api(path, body) {
    const init = {
      credentials: "same-origin",
      headers: { "X-Muse-Request": "1" },
    };
    if (body !== undefined) {
      init.method = "POST";
      init.headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    const res = await fetch(path, init);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      const err = new Error(data.error || "Request failed (" + res.status + ")");
      err.status = res.status;
      throw err;
    }
    return data;
  }

  function randomHex64() {
    const bytes = new Uint8Array(32);
    crypto.getRandomValues(bytes);
    return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  }

  function parsePairToken() {
    const hash = window.location.hash || "";
    const match = hash.match(/pair=([0-9a-fA-F]+)/);
    return match ? match[1] : null;
  }

  function hideAllViews() {
    show($("view-pair"), false);
    show($("view-unpaired"), false);
    show($("view-sessions"), false);
    show($("view-detail"), false);
    show($("btn-back"), false);
  }

  function connectEvents() {
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
    const es = new EventSource("/api/events");
    es.addEventListener("change", () => {
      if (state.activeSessionId) {
        loadSession(state.activeSessionId);
      } else {
        loadSessions();
      }
    });
    es.addEventListener("revoked", () => {
      es.close();
      state.eventSource = null;
      state.device = null;
      show($("btn-logout"), false);
      show($("mode-badge"), false);
      hideAllViews();
      show($("view-unpaired"), true);
      setBanner("This device was revoked on the desktop.", true);
    });
    state.eventSource = es;
  }

  async function loadSessions() {
    hideAllViews();
    show($("view-sessions"), true);
    state.activeSessionId = null;
    const listEl = $("sessions-list");
    listEl.textContent = "Loading sessions...";
    try {
      const data = await api("/api/sessions");
      const sessions = Array.isArray(data.sessions) ? data.sessions : [];
      listEl.textContent = "";
      if (sessions.length === 0) {
        const empty = document.createElement("div");
        empty.className = "card muted";
        empty.textContent = "No active sessions on your desktop yet.";
        listEl.appendChild(empty);
        return;
      }
      for (const s of sessions) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "session-item col";
        const title = document.createElement("div");
        title.className = "session-title";
        title.textContent = s.title || s.workspace || s.id;
        const meta = document.createElement("div");
        meta.className = "muted";
        meta.textContent = [s.provider, s.workspace, s.running ? "running" : "idle"]
          .filter(Boolean)
          .join(" · ");
        btn.appendChild(title);
        btn.appendChild(meta);
        btn.addEventListener("click", () => loadSession(s.id));
        listEl.appendChild(btn);
      }
    } catch (err) {
      setBanner(err.message, true);
    }
  }

  async function loadSession(id) {
    hideAllViews();
    show($("view-detail"), true);
    show($("btn-back"), true);
    state.activeSessionId = id;
    const turnsEl = $("detail-turns");
    turnsEl.textContent = "Loading transcript...";
    const canControl = Boolean(state.device && state.device.control);
    show($("composer-box"), canControl);
    show($("readonly-note"), !canControl);
    try {
      const data = await api("/api/sessions/" + encodeURIComponent(id));
      const summary = data.summary || {};
      $("detail-title").textContent = summary.title || summary.workspace || id;
      $("detail-meta").textContent = [summary.provider, summary.running ? "running" : "idle"]
        .filter(Boolean)
        .join(" · ");
      const events = Array.isArray(data.events) ? data.events : [];
      turnsEl.textContent = "";
      if (events.length === 0) {
        const empty = document.createElement("div");
        empty.className = "muted";
        empty.textContent = "No messages in this session yet.";
        turnsEl.appendChild(empty);
        return;
      }
      for (const ev of events.slice(-80)) {
        const text = ev.text || ev.prompt || ev.message || ev.content;
        if (typeof text !== "string" || !text.trim()) continue;
        const box = document.createElement("div");
        box.className = "turn";
        const role = document.createElement("div");
        role.className = "turn-role";
        role.textContent = ev.kind || ev.role || "event";
        const body = document.createElement("div");
        body.textContent = text;
        box.appendChild(role);
        box.appendChild(body);
        turnsEl.appendChild(box);
      }
    } catch (err) {
      setBanner(err.message, true);
    }
  }

  async function startPairing(invitation) {
    hideAllViews();
    show($("view-pair"), true);
    const nameInput = $("device-name");
    if (!nameInput.value) {
      nameInput.value = /Mobile|Android|iPhone|iPad/i.test(navigator.userAgent)
        ? "Mobile Browser"
        : "Remote Browser";
    }
    const pairBtn = $("btn-pair");
    const errEl = $("pair-error");
    pairBtn.onclick = async () => {
      show(errEl, false);
      pairBtn.disabled = true;
      const claim = randomHex64();
      try {
        const res = await api("/api/pair/claim", {
          invitation,
          claim,
          name: nameInput.value.trim() || "Remote Browser",
        });
        $("pair-code").textContent = (res.pending && res.pending.code) || "";
        show($("pair-pending"), true);
        if (state.pairPollTimer) clearInterval(state.pairPollTimer);
        state.pairPollTimer = setInterval(async () => {
          try {
            const done = await api("/api/pair/finish", { claim });
            if (done.status === "paired") {
              clearInterval(state.pairPollTimer);
              state.pairPollTimer = null;
              window.history.replaceState(null, "", "/");
              await boot();
            }
          } catch (pollErr) {
            clearInterval(state.pairPollTimer);
            state.pairPollTimer = null;
            pairBtn.disabled = false;
            errEl.textContent = pollErr.message;
            show(errEl, true);
          }
        }, 1500);
      } catch (err) {
        pairBtn.disabled = false;
        errEl.textContent = err.message;
        show(errEl, true);
      }
    };
  }

  async function boot() {
    setBanner("", false);
    const pairToken = parsePairToken();
    try {
      const me = await api("/api/me");
      state.device = me.device || null;
      state.computer = me.computer || null;
      const badge = $("mode-badge");
      if (state.device) {
        badge.textContent = state.device.control ? "Full Control" : "View-Only";
        badge.className = state.device.control ? "badge ok" : "badge warn";
        show(badge, true);
      }
      show($("btn-logout"), true);
      $("host-info").textContent = state.computer
        ? "Connected to " + state.computer
        : "Connected to VelumCode";
      connectEvents();
      await loadSessions();
    } catch (_) {
      show($("btn-logout"), false);
      show($("mode-badge"), false);
      if (pairToken) {
        await startPairing(pairToken);
      } else {
        hideAllViews();
        show($("view-unpaired"), true);
      }
    }
  }

  $("btn-back").addEventListener("click", () => loadSessions());
  $("btn-refresh").addEventListener("click", () => loadSessions());
  $("btn-logout").addEventListener("click", async () => {
    try {
      await api("/api/logout", {});
    } catch (_) {
      // Ignore logout errors and reset UI.
    }
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
    state.device = null;
    await boot();
  });
  $("btn-send").addEventListener("click", async () => {
    const prompt = $("prompt-input").value.trim();
    if (!prompt || !state.activeSessionId) return;
    $("btn-send").disabled = true;
    try {
      await api("/api/sessions/" + encodeURIComponent(state.activeSessionId) + "/send", {
        prompt,
      });
      $("prompt-input").value = "";
      await loadSession(state.activeSessionId);
    } catch (err) {
      setBanner(err.message, true);
    } finally {
      $("btn-send").disabled = false;
    }
  });
  $("btn-stop").addEventListener("click", async () => {
    if (!state.activeSessionId) return;
    try {
      await api("/api/sessions/" + encodeURIComponent(state.activeSessionId) + "/stop", {});
      await loadSession(state.activeSessionId);
    } catch (err) {
      setBanner(err.message, true);
    }
  });

  boot();
})();
