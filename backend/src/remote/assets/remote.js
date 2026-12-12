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
    if (state.refreshTimer) {
      clearTimeout(state.refreshTimer);
      state.refreshTimer = null;
    }
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
    const es = new EventSource("/api/events");
    es.addEventListener("change", () => {
      if (state.refreshTimer || state.eventSource !== es) return;
      state.refreshTimer = setTimeout(() => {
        state.refreshTimer = null;
        if (state.eventSource !== es || !state.device) return;
        if (state.activeSessionId) {
          loadSession(state.activeSessionId, { silent: true });
        } else {
          loadSessions({ silent: true });
        }
      }, 250);
    });
    es.addEventListener("revoked", () => {
      if (state.refreshTimer) {
        clearTimeout(state.refreshTimer);
        state.refreshTimer = null;
      }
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

  async function loadSessions(opts) {
    const silent = Boolean(opts && opts.silent);
    hideAllViews();
    show($("view-sessions"), true);
    state.activeSessionId = null;
    const listEl = $("sessions-list");
    if (!silent) {
      listEl.textContent = "Loading sessions...";
    }
    try {
      const data = await api("/api/sessions");
      if (state.activeSessionId !== null) return;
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

  function buildTranscriptTurns(events) {
    const turns = [];
    for (const entry of events) {
      const ev = entry && entry.event ? entry.event : entry;
      if (!ev || typeof ev !== "object") continue;
      const kind = ev.kind || ev.role || "";
      if (kind === "turn_start" && typeof ev.prompt === "string" && ev.prompt.trim()) {
        turns.push({ role: "You", text: ev.prompt });
      } else if (kind === "assistant_delta" && typeof ev.text === "string") {
        const prev = turns[turns.length - 1];
        if (prev && prev.role === "Assistant") {
          prev.text += ev.text;
        } else {
          turns.push({ role: "Assistant", text: ev.text });
        }
      } else if (kind === "assistant_message" && typeof ev.text === "string" && ev.text.trim()) {
        turns.push({ role: "Assistant", text: ev.text });
      } else if (kind === "notice" && typeof ev.text === "string" && ev.text.trim()) {
        turns.push({ role: "Notice", text: ev.text });
      } else if (kind === "error" && typeof ev.message === "string" && ev.message.trim()) {
        turns.push({ role: "Error", text: ev.message });
      } else if (kind === "tool_start" && typeof ev.name === "string") {
        const label = ev.detail ? ev.name + ": " + ev.detail : ev.name;
        turns.push({ role: "Tool", text: label });
      } else {
        const fallback = ev.text || ev.prompt || ev.message || ev.content;
        if (typeof fallback === "string" && fallback.trim()) {
          turns.push({ role: kind || "event", text: fallback });
        }
      }
    }
    return turns.filter((t) => typeof t.text === "string" && t.text.trim());
  }

  async function loadSession(id, opts) {
    const silent = Boolean(opts && opts.silent);
    hideAllViews();
    show($("view-detail"), true);
    show($("btn-back"), true);
    state.activeSessionId = id;
    const turnsEl = $("detail-turns");
    if (!silent) {
      turnsEl.textContent = "Loading transcript...";
    }
    const canControl = Boolean(state.device && state.device.control);
    show($("composer-box"), canControl);
    show($("readonly-note"), !canControl);
    try {
      const data = await api("/api/sessions/" + encodeURIComponent(id));
      if (state.activeSessionId !== id) return;
      const summary = data.session || data.summary || {};
      $("detail-title").textContent = summary.title || summary.workspace || id;
      $("detail-meta").textContent = [summary.provider, summary.running ? "running" : "idle"]
        .filter(Boolean)
        .join(" · ");
      const events = Array.isArray(data.events) ? data.events : [];
      const turns = buildTranscriptTurns(events);
      turnsEl.textContent = "";
      if (turns.length === 0) {
        const empty = document.createElement("div");
        empty.className = "muted";
        empty.textContent = "No messages in this session yet.";
        turnsEl.appendChild(empty);
        return;
      }
      for (const turn of turns.slice(-80)) {
        const box = document.createElement("div");
        box.className = "turn";
        const role = document.createElement("div");
        role.className = "turn-role";
        role.textContent = turn.role;
        const body = document.createElement("div");
        body.textContent = turn.text;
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
        if (state.pairPollTimer) {
          clearTimeout(state.pairPollTimer);
          state.pairPollTimer = null;
        }
        const poll = async () => {
          try {
            const done = await api("/api/pair/finish", { claim });
            if (done.status === "paired") {
              state.pairPollTimer = null;
              window.history.replaceState(null, "", "/");
              await boot();
              return;
            }
            state.pairPollTimer = setTimeout(poll, 1500);
          } catch (pollErr) {
            state.pairPollTimer = null;
            pairBtn.disabled = false;
            errEl.textContent = pollErr.message;
            show(errEl, true);
          }
        };
        state.pairPollTimer = setTimeout(poll, 1500);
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
