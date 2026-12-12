(() => {
  const root = document.documentElement;
  const savedTheme = localStorage.getItem("velum-docs-theme") || "one-dark";
  const setTheme = (theme) => {
    root.setAttribute("data-theme", theme);
    localStorage.setItem("velum-docs-theme", theme);
    document.querySelectorAll(".theme-btn").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.theme === theme);
    });
  };
  setTheme(savedTheme);

  document.querySelectorAll(".theme-btn").forEach((btn) => {
    btn.addEventListener("click", () => setTheme(btn.dataset.theme));
  });

  // Mobile sidebar drawer
  const menuToggle = document.getElementById("menu-toggle");
  const sidebar = document.getElementById("sidebar");
  const backdrop = document.getElementById("sidebar-backdrop");
  const setDrawer = (open) => {
    if (!sidebar || !backdrop || !menuToggle) return;
    sidebar.classList.toggle("open", open);
    backdrop.classList.toggle("open", open);
    menuToggle.setAttribute("aria-expanded", String(open));
  };
  menuToggle?.addEventListener("click", () => {
    setDrawer(!sidebar?.classList.contains("open"));
  });
  backdrop?.addEventListener("click", () => setDrawer(false));
  sidebar?.querySelectorAll("a").forEach((a) => {
    a.addEventListener("click", () => setDrawer(false));
  });
  document.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") setDrawer(false);
  });

  // Interactive v2.28 Activity Bar + Workspace View switcher
  const viewIds = ["editor", "team", "extensions", "hub"];
  const selectMockView = (view) => {
    if (!viewIds.includes(view)) return;
    const editorEl = document.getElementById("mock-view-editor");
    if (editorEl) editorEl.style.display = view === "editor" ? "" : "none";
    ["team", "extensions", "hub"].forEach((id) => {
      const el = document.getElementById(`mock-view-${id}`);
      if (el) el.classList.toggle("active", id === view);
    });
    document.querySelectorAll("[data-mock-view]").forEach((el) => {
      const isSettings = el.title && el.title.startsWith("Settings");
      el.classList.toggle("active", !isSettings && el.dataset.mockView === view);
    });
  };
  document.querySelectorAll("[data-mock-view]").forEach((el) => {
    el.addEventListener("click", () => selectMockView(el.dataset.mockView));
  });

  // Interactive IDE mockup tab switcher
  const mockTabs = {
    rust: {
      crumb: "app › src › watcher.rs",
      diffAdd: "+134",
      diffDel: "-0",
      lang: "Rust",
      blame: "Blame L24 · 4fd9049 · Debounced OS filesystem watcher",
      code: `<span class="tok-kw">pub fn</span> <span class="tok-fn">start</span>(root: <span class="tok-ty">PathBuf</span>, tx: <span class="tok-ty">Sender</span>) -&gt; <span class="tok-ty">Self</span> {\n    <span class="tok-cm">// OS-native watcher (0% idle CPU)</span>\n    <span class="tok-kw">let</span> watcher = notify::<span class="tok-fn">recommended_watcher</span>(<span class="tok-kw">move</span> |res| {\n        <span class="tok-kw">if let</span> <span class="tok-ty">Ok</span>(ev) = res &amp;&amp; <span class="tok-fn">any_live_path</span>(&amp;ev.paths) {\n            <span class="tok-kw">let</span> _ = raw_tx.<span class="tok-fn">send</span>(());\n        }\n    });\n    <span class="tok-ty">Self</span> { _watcher: watcher, _stop_tx: <span class="tok-ty">Some</span>(stop_tx) }\n}`,
    },
    luau: {
      crumb: "src › ServerScriptService › Economy.server.luau",
      diffAdd: "+28",
      diffDel: "-4",
      lang: "Luau (Roblox)",
      blame: "Blame L11 · Gojo synced · luau-lsp + globalTypes.d.luau",
      code: `<span class="tok-cm">--!strict</span>\n<span class="tok-kw">local</span> Players = game:<span class="tok-fn">GetService</span>(<span class="tok-str">"Players"</span>)\n<span class="tok-kw">local</span> ReplicatedStorage = game:<span class="tok-fn">GetService</span>(<span class="tok-str">"ReplicatedStorage"</span>)\n\n<span class="tok-kw">export type</span> <span class="tok-ty">Wallet</span> = { coins: <span class="tok-ty">number</span>, streak: <span class="tok-ty">number</span> }\n\n<span class="tok-kw">local function</span> <span class="tok-fn">grantDailyBonus</span>(player: <span class="tok-ty">Player</span>, amount: <span class="tok-ty">number</span>)\n    <span class="tok-fn">print</span>(<span class="tok-str">\`Granted \${amount} coins to \${player.Name}\`</span>)\n<span class="tok-kw">end</span>`,
    },
    themes: {
      crumb: "app › src › themes.rs",
      diffAdd: "+1347",
      diffDel: "-0",
      lang: "Rust",
      blame: "Blame L18 · 0341379 · Convert Zed & VS Code themes into ~40 named UI roles",
      code: `<span class="tok-kw">pub const</span> <span class="tok-ty">THEME_SCHEMA</span>: <span class="tok-ty">u32</span> = <span class="tok-num">2</span>;\n\n<span class="tok-cm">/// Maps Zed &amp; VS Code keys into ~40 chrome roles</span>\n<span class="tok-kw">pub fn</span> <span class="tok-fn">from_zed_family</span>(json: &amp;<span class="tok-ty">str</span>) -&gt; <span class="tok-ty">Vec</span>&lt;<span class="tok-ty">Theme</span>&gt; {\n    <span class="tok-cm">// Alpha compositing + ≥4.5:1 subtle contrast</span>\n    <span class="tok-fn">parse_zed</span>(json).<span class="tok-fn">into_iter</span>().<span class="tok-fn">map</span>(<span class="tok-fn">resolve_roles</span>).<span class="tok-fn">collect</span>()\n}`,
    },
  };

  const selectMockTab = (key) => {
    const data = mockTabs[key];
    if (!data) return;
    selectMockView("editor");
    document.querySelectorAll("[data-mock-tab]").forEach((el) => {
      el.classList.toggle("active", el.dataset.mockTab === key);
    });
    const crumb = document.getElementById("mock-crumb");
    const add = document.getElementById("mock-add");
    const del = document.getElementById("mock-del");
    const code = document.getElementById("mock-code");
    const lang = document.getElementById("mock-lang");
    const blame = document.getElementById("mock-blame");
    if (crumb) crumb.textContent = data.crumb;
    if (add) add.textContent = data.diffAdd;
    if (del) del.textContent = data.diffDel;
    if (code) code.innerHTML = data.code;
    if (lang) lang.textContent = data.lang;
    if (blame) blame.textContent = data.blame;
  };

  document.querySelectorAll("[data-mock-tab]").forEach((el) => {
    el.addEventListener("click", () => selectMockTab(el.dataset.mockTab));
  });
  selectMockTab("rust");

  // Live keyboard shortcuts search + category pills
  const filterInput = document.getElementById("shortcut-filter");
  let activeCat = "all";
  const applyShortcutFilter = () => {
    const q = (filterInput?.value || "").trim().toLowerCase();
    document.querySelectorAll("#shortcuts-body tr").forEach((row) => {
      const cats = (row.dataset.cat || "").split(/\s+/);
      const catMatch = activeCat === "all" || cats.includes(activeCat);
      const textMatch = !q || row.textContent.toLowerCase().includes(q);
      row.style.display = catMatch && textMatch ? "" : "none";
    });
  };
  filterInput?.addEventListener("input", applyShortcutFilter);
  document.querySelectorAll(".cat-pill").forEach((pill) => {
    pill.addEventListener("click", () => {
      activeCat = pill.dataset.cat || "all";
      document.querySelectorAll(".cat-pill").forEach((p) => {
        p.classList.toggle("active", p === pill);
      });
      applyShortcutFilter();
    });
  });

  // Copy buttons on code blocks
  document.querySelectorAll(".copy-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const pre = btn.parentElement?.querySelector("pre");
      if (!pre) return;
      try {
        await navigator.clipboard.writeText(pre.innerText.trim());
        const old = btn.textContent;
        btn.textContent = "Copied!";
        setTimeout(() => {
          btn.textContent = old;
        }, 1500);
      } catch {
        btn.textContent = "Copy failed";
      }
    });
  });

  // Sidebar scrollspy
  const navLinks = Array.from(document.querySelectorAll(".sidebar a[href^='#']"));
  const sections = navLinks
    .map((a) => document.querySelector(a.getAttribute("href")))
    .filter(Boolean);

  const onScroll = () => {
    const threshold = Math.min(240, window.innerHeight * 0.3);
    let activeId = sections[0]?.id;
    for (const sec of sections) {
      if (sec.getBoundingClientRect().top <= threshold) {
        activeId = sec.id;
      }
    }
    if (window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 24) {
      activeId = sections[sections.length - 1]?.id || activeId;
    }
    navLinks.forEach((a) => {
      a.classList.toggle("active", a.getAttribute("href") === `#${activeId}`);
    });
  };
  window.addEventListener("scroll", onScroll, { passive: true });
  onScroll();

  // Live latest release metadata, installer link & changelog from GitHub Releases API
  fetch("https://api.github.com/repos/velumix/velum-code-2/releases/latest", {
    headers: { Accept: "application/vnd.github+json" },
  })
    .then((r) => (r.ok ? r.json() : null))
    .then((rel) => {
      if (!rel || !rel.tag_name) return;
      const tag = rel.tag_name;
      const pill = document.getElementById("live-version-pill");
      if (pill) pill.textContent = `GPUI · ${tag}`;

      const assets = Array.isArray(rel.assets) ? rel.assets : [];
      const setup = assets.find(
        (a) => typeof a.name === "string" && a.name.toLowerCase().endsWith(".exe")
      );
      const hasSig = assets.some(
        (a) =>
          typeof a.name === "string" &&
          (a.name.toLowerCase().endsWith(".sig") || a.name.toLowerCase() === "latest.json")
      );
      const mb = setup?.size ? ` (${(setup.size / (1024 * 1024)).toFixed(1)} MB)` : "";

      const heroBtn = document.getElementById("live-download-btn");
      if (heroBtn && setup?.browser_download_url) {
        heroBtn.href = setup.browser_download_url;
        heroBtn.textContent = `Download ${tag} Installer${mb}`;
      }

      const cardDl = document.getElementById("release-card-dl");
      if (cardDl && setup?.browser_download_url) {
        cardDl.href = setup.browser_download_url;
        cardDl.textContent = `Download ${tag} Setup.exe${mb}`;
      }

      const cardPage = document.getElementById("release-card-page");
      const stripLink = document.getElementById("live-release-link");
      if (rel.html_url) {
        if (cardPage) cardPage.href = rel.html_url;
        if (stripLink) stripLink.href = rel.html_url;
      }

      const cardTitle = document.getElementById("release-card-title");
      if (cardTitle) cardTitle.textContent = rel.name || `VelumCode ${tag} (GPUI)`;

      if (rel.published_at) {
        const dt = new Date(rel.published_at);
        const formatted = Number.isNaN(dt.getTime())
          ? ""
          : dt.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
        const cardDate = document.getElementById("release-card-date");
        if (cardDate && formatted) {
          cardDate.textContent = `Published ${formatted} · Windows x64`;
        }
        const summary = document.getElementById("live-release-summary");
        if (summary && formatted) {
          summary.textContent = `Latest: ${tag} (${formatted})${mb} · Per-user Windows x64 installer`;
        }
      }

      if (hasSig) {
        const badge = document.getElementById("live-sign-badge");
        if (badge) badge.textContent = "✓ Ed25519 Signed + SHA-256";
      }

      if (typeof rel.body === "string" && rel.body.trim()) {
        const lines = rel.body
          .split(/\r?\n/)
          .map((l) => l.trim().replace(/^[-*•]\s+/, ""))
          .filter((l) => l.length > 0 && !l.startsWith("#"))
          .slice(0, 6);
        const list = document.getElementById("release-notes-list");
        if (list && lines.length > 0) {
          list.textContent = "";
          for (const line of lines) {
            const li = document.createElement("li");
            li.textContent = line;
            list.appendChild(li);
          }
        }
      }
    })
    .catch(() => {});
})();
