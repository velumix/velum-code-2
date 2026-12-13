//! Structured product content for the VelumCode 2.0 GPUI website (v2.36.0).
use ely_core::primitives::IconName;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavSection {
    Overview,
    ChatAndAgents,
    IdeAndToolchains,
    WebGpuAndMobile,
    PerformanceAndSecurity,
    Shortcuts,
    InstallAndArch,
}

impl NavSection {
    pub const ALL: &'static [Self] = &[
        Self::Overview,
        Self::ChatAndAgents,
        Self::IdeAndToolchains,
        Self::WebGpuAndMobile,
        Self::PerformanceAndSecurity,
        Self::Shortcuts,
        Self::InstallAndArch,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::ChatAndAgents => "Chat & AI Studio",
            Self::IdeAndToolchains => "IDE & Toolchains",
            Self::WebGpuAndMobile => "WebGPU & Mobile",
            Self::PerformanceAndSecurity => "Performance & Security",
            Self::Shortcuts => "Shortcuts",
            Self::InstallAndArch => "Install & Architecture",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Overview => IconName::LayoutDashboard,
            Self::ChatAndAgents => IconName::Bot,
            Self::IdeAndToolchains => IconName::FileCode,
            Self::WebGpuAndMobile => IconName::Cpu,
            Self::PerformanceAndSecurity => IconName::Shield,
            Self::Shortcuts => IconName::Keyboard,
            Self::InstallAndArch => IconName::Terminal,
        }
    }

    pub fn key_hint(self) -> &'static str {
        match self {
            Self::Overview => "1",
            Self::ChatAndAgents => "2",
            Self::IdeAndToolchains => "3",
            Self::WebGpuAndMobile => "4",
            Self::PerformanceAndSecurity => "5",
            Self::Shortcuts => "6",
            Self::InstallAndArch => "7",
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            Self::Overview => "GETTING STARTED",
            Self::ChatAndAgents | Self::IdeAndToolchains | Self::WebGpuAndMobile => "PLATFORM",
            Self::PerformanceAndSecurity | Self::Shortcuts | Self::InstallAndArch => "REFERENCE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewView {
    Chat,
    Editor,
    TeamRoom,
    WebGpuForge,
    Extensions,
}

impl PreviewView {
    pub const ALL: &'static [Self] = &[
        Self::Chat,
        Self::Editor,
        Self::TeamRoom,
        Self::WebGpuForge,
        Self::Extensions,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Editor => "editor",
            Self::TeamRoom => "team",
            Self::WebGpuForge => "webgpu",
            Self::Extensions => "extensions",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat & Chats",
            Self::Editor => "Code Editor",
            Self::TeamRoom => "Team & Routines",
            Self::WebGpuForge => "WebGPU & Forge",
            Self::Extensions => "Market & Themes",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Chat => IconName::MessageSquare,
            Self::Editor => IconName::FileCode,
            Self::TeamRoom => IconName::Users,
            Self::WebGpuForge => IconName::Cpu,
            Self::Extensions => IconName::Palette,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorFileTab {
    WatcherRs,
    EconomyLuau,
    ThemesRs,
    ShaderWgsl,
}

impl EditorFileTab {
    pub const ALL: &'static [Self] = &[
        Self::WatcherRs,
        Self::EconomyLuau,
        Self::ThemesRs,
        Self::ShaderWgsl,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::WatcherRs => "watcher.rs",
            Self::EconomyLuau => "Economy.server.luau",
            Self::ThemesRs => "themes.rs",
            Self::ShaderWgsl => "pbr_pass.wgsl",
        }
    }

    pub fn language(self) -> &'static str {
        match self {
            Self::WatcherRs | Self::ThemesRs => "rust",
            Self::EconomyLuau => "lua",
            Self::ShaderWgsl => "wgsl",
        }
    }

    pub fn breadcrumb(self) -> &'static str {
        match self {
            Self::WatcherRs => "app / src / watcher.rs",
            Self::EconomyLuau => "src / ServerScriptService / Economy.server.luau",
            Self::ThemesRs => "app / src / themes.rs",
            Self::ShaderWgsl => "shaders / pbr_pass.wgsl",
        }
    }

    pub fn diff_stat(self) -> (&'static str, &'static str) {
        match self {
            Self::WatcherRs => ("+134", "-0"),
            Self::EconomyLuau => ("+28", "-4"),
            Self::ThemesRs => ("+1347", "-12"),
            Self::ShaderWgsl => ("+64", "-8"),
        }
    }

    pub fn blame(self) -> &'static str {
        match self {
            Self::WatcherRs => "Blame L24 · 4fd9049 · Debounced OS filesystem watcher (0% idle CPU)",
            Self::EconomyLuau => "Blame L11 · Gojo synced · luau-lsp + Roblox globalTypes.d.luau",
            Self::ThemesRs => "Blame L18 · 0341379 · Convert Zed & VS Code themes into ~40 UI roles",
            Self::ShaderWgsl => "Blame L09 · Live wgpu viewport · 120 FPS DirectX 12 / Vulkan",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::WatcherRs => "pub fn start(root: PathBuf, tx: UnboundedSender<()>) -> Self {\n    // OS-native filesystem watcher (350 ms debounce, 0% idle CPU)\n    let watcher = notify::recommended_watcher(move |res| {\n        if let Ok(ev) = res && any_live_path(&ev.paths) {\n            let _ = raw_tx.send(());\n        }\n    });\n    Self { _watcher: watcher, _stop_tx: Some(stop_tx) }\n}",
            Self::EconomyLuau => "--!strict\nlocal Players = game:GetService(\"Players\")\nlocal ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\nexport type Wallet = { coins: number, streak: number }\n\nlocal function grantDailyBonus(player: Player, amount: number)\n    print(`Granted {amount} coins to {player.Name}`)\nend",
            Self::ThemesRs => "pub const THEME_SCHEMA: u32 = 2;\n\n/// Maps Zed & VS Code keys into ~40 named GPUI chrome roles.\npub fn from_zed_family(json: &str) -> Vec<Theme> {\n    // Alpha compositing + >=4.5:1 subtle text contrast invariant\n    parse_zed(json).into_iter().map(resolve_roles).collect()\n}",
            Self::ShaderWgsl => "@fragment\nfn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {\n    let p = (uv - 0.5) * vec2<f32>(u.resolution.x / u.resolution.y, 1.0);\n    let glow = exp(-length(p) * 3.2) * (0.75 + 0.25 * sin(u.time * 2.0));\n    return vec4<f32>(0.90 * glow, 0.66 * glow, 0.24 * glow, 1.0);\n}",
        }
    }
}

pub struct DemoTool {
    pub name: &'static str,
    pub summary: &'static str,
    pub ms: u64,
    pub args: &'static str,
    pub result: &'static str,
}

pub struct DemoChat {
    pub title: &'static str,
    pub status: &'static str,
    pub working: bool,
    pub user_prompt: &'static str,
    pub thought_secs: u64,
    pub thought_body: &'static str,
    pub tools: &'static [DemoTool],
    pub edit_path: &'static str,
    pub edit_old: &'static str,
    pub edit_new: &'static str,
    pub reply: &'static str,
}

pub const DEMO_CHATS: &[DemoChat] = &[
    DemoChat {
        title: "Redesign Velum chat flow",
        status: "Working",
        working: true,
        user_prompt: "Redesign the Chat and Chats sidebar to flow like Hermes Desktop with borderless tool rows and Ctrl+N.",
        thought_secs: 4,
        thought_body: "1. Replace flat thread list with collapsible workspace card + active agent hero card.\n2. Bind Ctrl+N globally to NewChat.\n3. Streamline read/search/shell tool rows while preserving inline EDIT diff previews.",
        tools: &[
            DemoTool {
                name: "Read",
                summary: "src/workspace/chrome.rs",
                ms: 140,
                args: "{\"path\": \"app/src/workspace/chrome.rs\"}",
                result: "Read 1,372 lines · SidebarMode::Threads",
            },
            DemoTool {
                name: "Ran",
                summary: "cargo test --workspace",
                ms: 1420,
                args: "{\"command\": \"cargo test --workspace\"}",
                result: "test result: ok. 91 passed; 0 failed; 0 warnings",
            },
        ],
        edit_path: "app/src/workspace/chrome.rs",
        edit_old: "SidebarMode::Threads => \"AGENT THREADS\",\n// flat list rows",
        edit_new: "SidebarMode::Threads => return self.chats_sidebar(cx),\nKeyBinding::new(\"ctrl-n\", NewChat, None);",
        reply: "Updated the Chats sidebar, framed title pill with inline rename, borderless tool/thinking stream, and circular Send/Stop composer. All 91 workspace tests pass.",
    },
    DemoChat {
        title: "Gojo Roblox sync & Luau LSP",
        status: "4m",
        working: false,
        user_prompt: "Pull Economy.server.luau from Roblox Studio with Gojo and check strict Luau types.",
        thought_secs: 2,
        thought_body: "Detected place.json in workspace. Invoking built-in standalone Gojo sync to pull scripts without spawning an external CLI, then verifying 0 Luau diagnostics.",
        tools: &[
            DemoTool {
                name: "Gojo pull",
                summary: "ServerScriptService/Economy.server.luau",
                ms: 320,
                args: "{\"place\": \"place.json\", \"direction\": \"pull\"}",
                result: "Synced 14 scripts from live Roblox Studio session",
            },
        ],
        edit_path: "src/ServerScriptService/Economy.server.luau",
        edit_old: "local function grantDailyBonus(player, amount)\n    print(amount)\nend",
        edit_new: "local function grantDailyBonus(player: Player, amount: number)\n    print(`Granted {amount} coins to {player.Name}`)\nend",
        reply: "Synced 14 scripts from Roblox Studio and resolved strict Luau annotations with 0 LSP warnings.",
    },
    DemoChat {
        title: "Bake PBR textures via Velum Forge",
        status: "22m",
        working: false,
        user_prompt: "Generate a 4-tier LOD sci-fi crate and preview it in the native wgpu PBR viewport.",
        thought_secs: 5,
        thought_body: "Dispatching standalone Velum Forge pipeline: B-Rep CAD solid -> Blender 5.2+ Cycles 2K GPU PBR bake -> LOD0..LOD3 glTF export.",
        tools: &[
            DemoTool {
                name: "Velum forge",
                summary: "bake_pbr_lod --tiers 4 --res 2048",
                ms: 3840,
                args: "{\"asset\": \"scifi_crate\", \"lods\": 4, \"resolution\": 2048}",
                result: "Exported lod0..lod3.glb (albedo, normal, metallic-roughness)",
            },
        ],
        edit_path: "assets/forge_manifest.json",
        edit_old: "{\n  \"asset\": \"scifi_crate\",\n  \"lods\": []\n}",
        edit_new: "{\n  \"asset\": \"scifi_crate\",\n  \"lods\": [\"lod0.glb\", \"lod1.glb\", \"lod2.glb\", \"lod3.glb\"]\n}",
        reply: "Exported 4 LOD tiers with packed PBR textures and opened `scifi_crate_lod0.glb` directly in the native WebGPU viewport.",
    },
];

pub struct FeatureCard {
    pub badge: &'static str,
    pub title: &'static str,
    pub body: &'static str,
}

pub const CHAT_FEATURES: &[FeatureCard] = &[
    FeatureCard {
        badge: "Hermes Flow",
        title: "Chats Sidebar & Borderless Stream",
        body: "Collapsible workspace card, active agent hero card, Ctrl+N new chat, inline title rename, right-aligned bubbles, and borderless Read/Ran/Thought rows that unfold on click.",
    },
    FeatureCard {
        badge: "9 CLI Providers",
        title: "In-Process Multi-Provider Runner",
        body: "Muse, Codex, Claude, Antigravity, Bonsai, OpenCode, SubQ, MiMo, and SillyTavern run inside one Tauri-free Rust backend with native OAuth/API auth and live rate-limit telemetry.",
    },
    FeatureCard {
        badge: "Mid-Turn Control",
        title: "Steer, Queues & Inline Diffs",
        body: "Inject mid-turn steering without cancelling work, queue follow-ups, review inline green/red code edit diffs directly in chat, and jump straight to files with Open or Diff.",
    },
    FeatureCard {
        badge: "Self-Improvement",
        title: "Closed-Loop Memory & Skills",
        body: "SQLite FTS5 + Markdown Memory Vault, curated Skill & Plugin catalogs, per-turn MCP stdio tool bridge, and background reflection that captures durable project lessons automatically.",
    },
    FeatureCard {
        badge: "Bots & Team Room",
        title: "Role-Specialized War Room",
        body: "Synthesize custom bot profiles with distinct providers, models, and approval policies. Watch bots collaborate, hand off Kanban cards, and respond to live @mentions.",
    },
    FeatureCard {
        badge: "Routines & Market",
        title: "Scheduled Cron & 1-Click Catalog",
        body: "Timezone-aware 5-field cron Routines with persistent cross-run notepads, plus Velum Market for 1-click Skills, Routines, Bots, and workspace Presets.",
    },
];

pub const AI_PROVIDERS: &[&str] = &[
    "Muse",
    "Codex",
    "Claude",
    "Antigravity",
    "Bonsai",
    "OpenCode",
    "SubQ",
    "MiMo",
    "SillyTavern",
];

pub const IDE_FEATURES: &[FeatureCard] = &[
    FeatureCard {
        badge: "GPUI Editor",
        title: "Split Editing & 37 Languages",
        body: "GPU-rendered text editor with Tree-sitter highlighting across 36 languages plus WGSL, side-by-side splits (Ctrl+\\), multi-cursor (Ctrl+D), dirty tab guards, and 0% idle OS file watcher.",
    },
    FeatureCard {
        badge: "~40 Theme Roles",
        title: "Zed & Open VSX Extensions",
        body: "Unified THEME_SCHEMA = 2 pipeline converts built-in and imported Zed / VS Code themes with alpha compositing and >=4.5:1 contrast. Switch color & file icon themes live.",
    },
    FeatureCard {
        badge: "Gojo Built-In",
        title: "Standalone Roblox Studio Sync",
        body: "First-class Luau + Gojo integration right in the title bar: Pull, Push (auto-saving dirty tabs), Dry Run, and Create without external tooling, paired with auto-installed luau-lsp + globalTypes.",
    },
    FeatureCard {
        badge: "Velum Forge",
        title: "CAD & Blender PBR Bridge",
        body: "Built-in standalone Velum Forge pipeline for precision B-Rep CAD generation, Blender 5.2+ Cycles GPU PBR baking, and 4-tier game LOD export directly from your IDE and AI agents.",
    },
    FeatureCard {
        badge: "Notebooks & Colab",
        title: "Native .ipynb & Cloud GPUs",
        body: "Execute Jupyter cells locally or on Google Colab GPU runtimes via native OAuth + Colab MCP bridge, plus live split preview for Images, SVGs, Markdown, and WebView2 localhost.",
    },
    FeatureCard {
        badge: "Git & Terminal",
        title: "Source Control, GitHub & ConPTY",
        body: "Stage/commit with AI Commit Drafter, split/unified diffs, inline gutter Revert Hunk, native GitHub PRs/Issues Hub, and multi-tab ConPTY PowerShell/Bash/CMD terminals.",
    },
];

pub const TOOLCHAINS: &[(&str, &str, &str, &str)] = &[
    ("Roblox Luau", "place.json, *.luau, .luaurc", "luau-lsp", "Windows x64 binary + Roblox globalTypes.d.luau"),
    ("Rust", "Cargo.toml, *.rs", "rust-analyzer", "rustup component or managed release zip"),
    ("TypeScript / JS", "package.json, *.ts/*.tsx", "typescript-language-server", "Managed npm install inside tools/npm"),
    ("Python", "pyproject.toml, *.py", "basedpyright / pyright", "uv tool, pip --user, or managed npm"),
    ("Go", "go.mod, *.go", "gopls", "go install golang.org/x/tools/gopls@latest"),
    ("C / C++", "CMakeLists.txt, compile_commands.json", "clangd", "Managed Windows clangd zip"),
    ("Zig", "build.zig, *.zig", "zls", "Managed Windows x86_64 zls zip"),
    ("C#", "*.csproj, *.sln, *.cs", "csharp-ls", "dotnet tool install --global csharp-ls"),
    ("WebGPU WGSL", "*.wgsl, *.wesl", "wgsl-analyzer", "cargo install or managed Windows zip"),
];

pub const BUNDLED_LANGUAGES: &[&str] = &[
    "Rust", "Luau (Roblox)", "TypeScript / TSX", "Python", "Go", "C / C++", "Zig", "C#",
    "WGSL", "JavaScript", "Java", "Kotlin", "Swift", "Lua", "Ruby", "PHP", "Elixir", "Scala",
    "HTML / SVG", "CSS / SCSS", "Astro / Svelte", "JSON / TOML / YAML", "SQL / GraphQL",
    "Bash / CMake", "Markdown / Diff",
];

pub const WEBGPU_MOBILE_FEATURES: &[FeatureCard] = &[
    FeatureCard {
        badge: "Live WGSL",
        title: "Zero-Browser Shader Playground",
        body: "Native wgpu (DirectX 12 / Vulkan) child HWND running on a dedicated render thread with 0.0% idle GPU usage, live uniforms (u.resolution, u.time, u.mouse), FPS HUD, and non-panicking validation.",
    },
    FeatureCard {
        badge: "PBR 3D Viewer",
        title: "Native .glb / .gltf / .obj",
        body: "Cook-Torrance PBR material shading (albedo, metallic-roughness, normal maps), Lit / Wireframe / Normals modes, orbit/pan/zoom camera, and triangle / bounding-box metrics.",
    },
    FeatureCard {
        badge: "@compute + Vision",
        title: "GPU Compute & Agent Snapshots",
        body: "Dispatch WGSL @compute shaders over storage buffers, inspect readback f32/hex heatmaps, and click Snapshot to send a viewport capture directly into the AI composer.",
    },
    FeatureCard {
        badge: "Android GPUI",
        title: "Native Mobile App (mobile-gpui)",
        body: "Companion Android APK built in Rust + GPUI (gpui-mobile + cargo-ndk) with bearer-authenticated Remote API, live streaming turns, mid-turn steering, Routines, and Velum Market.",
    },
    FeatureCard {
        badge: "4 Transports",
        title: "LAN, Tailscale, Tunnel & USB",
        body: "Pair your phone or tablet via QR code over local Wi-Fi, private Tailscale tailnet, Cloudflare Quick Tunnel, or wired USB/ADB with isolated per-transport pairing tokens.",
    },
    FeatureCard {
        badge: "Web Showcase",
        title: "GPUI + Ely Right In This Browser",
        body: "This website itself compiles Rust (site-gpui/) to wasm32-unknown-unknown and renders with GPUI 0.3.16 + Ely GPUI Components directly onto WebGPU / WebGL2.",
    },
];

pub const SECURITY_FEATURES: &[FeatureCard] = &[
    FeatureCard {
        badge: "Ed25519 + SHA-256",
        title: "Cryptographically Signed Updates",
        body: "Every release signs velum-code-2-installer-v1 (version + SHA-256) with a pinned Ed25519 key. The updater enforces HTTPS GitHub hosts across redirects and verifies digests before launch.",
    },
    FeatureCard {
        badge: "Fail-Closed",
        title: "Extension Consent & DPAPI Secrets",
        body: "Static themes and icon packs activate immediately. Node.js main extensions install disabled until explicitly approved, and stored credentials are sealed with Windows DPAPI.",
    },
    FeatureCard {
        badge: "Demand Vsync",
        title: "0.0–0.1% Idle CPU at 240 Hz",
        body: "A targeted patch to gpui-pre-windows puts the vsync loop completely to sleep when idle instead of waking 240 times per second, keeping battery and thermal draw near zero.",
    },
    FeatureCard {
        badge: "Isolated Auth",
        title: "Bearer & HMAC-SHA256 Webhooks",
        body: "Remote API enforces Origin/CSRF boundaries plus Bearer tokens issued once during QR pairing, while inbound automation webhooks use constant-time Bearer or HMAC-SHA256 verification.",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutCategory {
    All,
    Navigation,
    Editor,
    Lsp,
    Git,
    Terminal,
    Agent,
    Notebooks,
}

impl ShortcutCategory {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Navigation,
        Self::Editor,
        Self::Lsp,
        Self::Git,
        Self::Terminal,
        Self::Agent,
        Self::Notebooks,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Navigation => "nav",
            Self::Editor => "editor",
            Self::Lsp => "lsp",
            Self::Git => "git",
            Self::Terminal => "term",
            Self::Agent => "agent",
            Self::Notebooks => "nb",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Navigation => "Navigation",
            Self::Editor => "Editor",
            Self::Lsp => "LSP",
            Self::Git => "Git",
            Self::Terminal => "Terminal",
            Self::Agent => "Agent",
            Self::Notebooks => "Notebooks",
        }
    }
}

pub struct ShortcutRow {
    pub keystroke: &'static str,
    pub display: &'static str,
    pub action: &'static str,
    pub category: ShortcutCategory,
}

pub const SHORTCUTS: &[ShortcutRow] = &[
    ShortcutRow { keystroke: "ctrl-n", display: "Ctrl+N", action: "Start a new chat and focus composer", category: ShortcutCategory::Agent },
    ShortcutRow { keystroke: "ctrl-shift-a", display: "Ctrl+Shift+A", action: "Toggle docked Velum Agent panel", category: ShortcutCategory::Agent },
    ShortcutRow { keystroke: "ctrl-k", display: "Ctrl+K", action: "Inline AI Edit prompt with post-turn Quick Diff", category: ShortcutCategory::Agent },
    ShortcutRow { keystroke: "ctrl-l", display: "Ctrl+L", action: "Attach highlighted lines (file:L1-L2) to Agent", category: ShortcutCategory::Agent },
    ShortcutRow { keystroke: "ctrl-p", display: "Ctrl+P", action: "Fuzzy Quick Open file across workspace", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-shift-p", display: "Ctrl+Shift+P", action: "Command Palette (commands, themes, chats, history)", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-b", display: "Ctrl+B", action: "Toggle Left Sidebar (Explorer / Search / Chats)", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-g", display: "Ctrl+G", action: "Go to line or line:col", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-alt-o", display: "Ctrl+Alt+O", action: "Switch Recent Workspace popover", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-shift-x", display: "Ctrl+Shift+X", action: "Open Extensions, Velum Market & Themes", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-,", display: "Ctrl+,", action: "Open categorized Settings & Shortcuts", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "escape", display: "Esc", action: "Dismiss active overlay or stop running chat turn", category: ShortcutCategory::Navigation },
    ShortcutRow { keystroke: "ctrl-\\", display: "Ctrl+\\", action: "Toggle side-by-side Split Editor pane", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-shift-v", display: "Ctrl+Shift+V", action: "Toggle Split Preview (Images, SVG, Markdown, WebView2)", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-s", display: "Ctrl+S", action: "Save active file (optional Format-on-Save)", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-shift-t", display: "Ctrl+Shift+T", action: "Reopen last closed editor tab", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-shift-f", display: "Ctrl+Shift+F", action: "Workspace Search & Replace (literal or regex)", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-d", display: "Ctrl+D", action: "Select word / add next occurrence (multi-cursor)", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-/", display: "Ctrl+/", action: "Toggle language-aware line comment", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "alt-z", display: "Alt+Z", action: "Toggle soft wrap across editor panes", category: ShortcutCategory::Editor },
    ShortcutRow { keystroke: "ctrl-shift-o", display: "Ctrl+Shift+O", action: "Go to Symbol in active file (LSP)", category: ShortcutCategory::Lsp },
    ShortcutRow { keystroke: "ctrl-.", display: "Ctrl+.", action: "Open floating LSP Quick Fix & Code Actions", category: ShortcutCategory::Lsp },
    ShortcutRow { keystroke: "shift-f12", display: "Shift+F12", action: "Find All References across workspace (LSP)", category: ShortcutCategory::Lsp },
    ShortcutRow { keystroke: "shift-alt-f", display: "Shift+Alt+F", action: "Format active document via LSP", category: ShortcutCategory::Lsp },
    ShortcutRow { keystroke: "ctrl-shift-m", display: "Ctrl+Shift+M", action: "Open Problems panel with 1-click Fix with Agent", category: ShortcutCategory::Lsp },
    ShortcutRow { keystroke: "f2", display: "F2", action: "Rename Symbol via LSP or Explorer item", category: ShortcutCategory::Lsp },
    ShortcutRow { keystroke: "ctrl-shift-g", display: "Ctrl+Shift+G", action: "Git Source Control, Split/Unified Diff & History", category: ShortcutCategory::Git },
    ShortcutRow { keystroke: "alt-f5", display: "Alt+F5", action: "Jump to next Git gutter hunk (inline Revert)", category: ShortcutCategory::Git },
    ShortcutRow { keystroke: "ctrl-`", display: "Ctrl+`", action: "Toggle Multi-Tab ConPTY Terminal Dock", category: ShortcutCategory::Terminal },
    ShortcutRow { keystroke: "shift-enter", display: "Shift+Enter", action: "Run active .ipynb notebook cell and advance", category: ShortcutCategory::Notebooks },
];

pub fn filter_shortcuts(category: ShortcutCategory, query: &str) -> Vec<&'static ShortcutRow> {
    let q = query.trim().to_ascii_lowercase();
    SHORTCUTS
        .iter()
        .filter(|row| category == ShortcutCategory::All || row.category == category)
        .filter(|row| {
            q.is_empty()
                || row.display.to_ascii_lowercase().contains(&q)
                || row.action.to_ascii_lowercase().contains(&q)
                || row.category.label().to_ascii_lowercase().contains(&q)
        })
        .collect()
}

pub const INSTALL_CLONE_CMD: &str = "git clone https://github.com/velumix/velum-code-2.git\ncd velum-code-2\ncargo test --workspace\ncargo build --release -p velum-code-2";
pub const INSTALL_PACK_CMD: &str = ".\\app\\installer\\build-installer.ps1";
pub const INSTALL_WEB_CMD: &str = "cd site-gpui\nrustup target add wasm32-unknown-unknown\ntrunk serve";

#[cfg(test)]
mod tests {
    use super::{ShortcutCategory, filter_shortcuts};

    #[test]
    fn filters_shortcuts_by_category_and_query() {
        let all = filter_shortcuts(ShortcutCategory::All, "");
        assert!(all.len() >= 25);

        let agent = filter_shortcuts(ShortcutCategory::Agent, "new chat");
        assert_eq!(agent.len(), 1);
        assert_eq!(agent[0].display, "Ctrl+N");

        let git = filter_shortcuts(ShortcutCategory::Git, "hunk");
        assert_eq!(git.len(), 1);
    }
}
