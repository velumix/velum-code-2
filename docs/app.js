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

  // Interactive IDE mockup tab switcher
  const mockTabs = {
    rust: {
      crumb: "app › src › watcher.rs",
      diffAdd: "+134",
      diffDel: "-0",
      lang: "Rust",
      blame: "Blame L24 · 4fd9049 · Neon — Debounced OS filesystem watcher",
      code: `<span class="tok-kw">pub fn</span> <span class="tok-fn">start</span>(root: <span class="tok-ty">PathBuf</span>, tx: <span class="tok-ty">UnboundedSender</span>&lt;()&gt;) -&gt; <span class="tok-ty">Self</span> {\n    <span class="tok-cm">// OS-native ReadDirectoryChangesW watcher (0% idle CPU)</span>\n    <span class="tok-kw">let</span> watcher = notify::<span class="tok-fn">recommended_watcher</span>(<span class="tok-kw">move</span> |res| {\n        <span class="tok-kw">if let</span> <span class="tok-ty">Ok</span>(ev) = res &amp;&amp; ev.paths.<span class="tok-fn">iter</span>().<span class="tok-fn">any</span>(|p| !<span class="tok-fn">should_ignore</span>(p)) {\n            <span class="tok-kw">let</span> _ = raw_tx.<span class="tok-fn">send</span>(());\n        }\n    });\n    <span class="tok-ty">Self</span> { _watcher: watcher, _stop_tx: <span class="tok-ty">Some</span>(stop_tx) }\n}`,
    },
    luau: {
      crumb: "src › ServerScriptService › Economy.server.luau",
      diffAdd: "+28",
      diffDel: "-4",
      lang: "Luau (Roblox)",
      blame: "Blame L11 · Gojo synced · luau-lsp + globalTypes.d.luau",
      code: `<span class="tok-cm">--!strict</span>\n<span class="tok-kw">local</span> Players = game:<span class="tok-fn">GetService</span>(<span class="tok-str">"Players"</span>)\n<span class="tok-kw">local</span> ReplicatedStorage = game:<span class="tok-fn">GetService</span>(<span class="tok-str">"ReplicatedStorage"</span>)\n\n<span class="tok-kw">export type</span> <span class="tok-ty">Wallet</span> = { coins: <span class="tok-ty">number</span>, streak: <span class="tok-ty">number</span> }\n\n<span class="tok-kw">local function</span> <span class="tok-fn">grantDailyBonus</span>(player: <span class="tok-ty">Player</span>, amount: <span class="tok-ty">number</span>)\n    <span class="tok-fn">print</span>(<span class="tok-str">\`Granted \${amount} coins to \${player.Name}\`</span>)\n<span class="tok-kw">end</span>`,
    },
  };

  const selectMockTab = (key) => {
    const data = mockTabs[key];
    if (!data) return;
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

  // Live keyboard shortcuts filter
  const filterInput = document.getElementById("shortcut-filter");
  if (filterInput) {
    filterInput.addEventListener("input", () => {
      const q = filterInput.value.trim().toLowerCase();
      document.querySelectorAll("#shortcuts-body tr").forEach((row) => {
        const text = row.textContent.toLowerCase();
        row.style.display = !q || text.includes(q) ? "" : "none";
      });
    });
  }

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
    let activeId = sections[0]?.id;
    for (const sec of sections) {
      if (sec.getBoundingClientRect().top <= 120) {
        activeId = sec.id;
      }
    }
    navLinks.forEach((a) => {
      a.classList.toggle("active", a.getAttribute("href") === `#${activeId}`);
    });
  };
  window.addEventListener("scroll", onScroll, { passive: true });
  onScroll();

  // Live latest release version & direct Windows installer link from GitHub Releases
  fetch("https://api.github.com/repos/velumix/velum-code-2/releases/latest", {
    headers: { Accept: "application/vnd.github+json" },
  })
    .then((r) => (r.ok ? r.json() : null))
    .then((rel) => {
      if (!rel || !rel.tag_name) return;
      const pill = document.getElementById("live-version-pill");
      if (pill) pill.textContent = `GPUI · ${rel.tag_name}`;
      const btn = document.getElementById("live-download-btn");
      if (btn && Array.isArray(rel.assets)) {
        const setup = rel.assets.find((a) =>
          typeof a.name === "string" && a.name.toLowerCase().endsWith(".exe")
        );
        if (setup && setup.browser_download_url) {
          const mb = setup.size ? ` (${(setup.size / (1024 * 1024)).toFixed(1)} MB)` : "";
          btn.href = setup.browser_download_url;
          btn.textContent = `Download ${rel.tag_name} Installer${mb}`;
        }
      }
    })
    .catch(() => {});
})();
