//! Velum Market — unified 1-click storefront inspired by Hermes Market.
//! Curates ready-to-install Procedural Skills (with linked references),
//! Routine Blueprints, Specialist Bot Templates, and MCP Tool Presets.
use crate::{
    bots::Profile as BotProfile,
    provider_models::RunOptions,
    providers::Provider,
    routines::{DeliveryTarget, Routine},
    skills::LocalDraft,
    tool_bridge::Permissions as ToolPermissions,
    AppHandle,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketKind {
    Skill,
    Routine,
    Bot,
    Preset,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketItem {
    pub id: String,
    pub kind: MarketKind,
    pub name: String,
    pub tagline: String,
    pub category: String,
    pub badge: String,
    pub tags: Vec<String>,
    pub installed: bool,
}

struct SkillSpec {
    id: &'static str,
    skill_id: &'static str,
    name: &'static str,
    tagline: &'static str,
    category: &'static str,
    tags: &'static [&'static str],
    body: &'static str,
    ref_file: Option<(&'static str, &'static str)>,
}

struct RoutineSpec {
    id: &'static str,
    name: &'static str,
    tagline: &'static str,
    category: &'static str,
    cron: &'static str,
    tags: &'static [&'static str],
    prompt: &'static str,
}

struct BotSpec {
    id: &'static str,
    name: &'static str,
    role: &'static str,
    tagline: &'static str,
    category: &'static str,
    avatar: &'static str,
    color: &'static str,
    cron: &'static str,
    tags: &'static [&'static str],
    soul: &'static str,
    agent: &'static str,
}

struct PresetSpec {
    id: &'static str,
    name: &'static str,
    tagline: &'static str,
    category: &'static str,
    tags: &'static [&'static str],
    perms: fn() -> ToolPermissions,
}

const SKILLS: &[SkillSpec] = &[
    SkillSpec {
        id: "mkt-skill-gpui-perf",
        skill_id: "local.gpui-rust-performance",
        name: "GPUI & Rust Performance",
        tagline: "Keep GPU-rendered Rust apps near 0.0% idle CPU and lean memory.",
        category: "Engineering",
        tags: &["rust", "gpui", "perf"],
        body: "---\nname: GPUI & Rust Performance\ndescription: Use when optimizing GPUI render loops, idle CPU, or Rust allocations.\n---\n\n# GPUI & Rust Performance\n\n## Core Rules\n- Never poll on every vblank; wake frames only on input, animation, or state invalidation.\n- Run Git, LSP, search, and network I/O off the GPUI UI thread.\n- Cache virtualized transcript rows and avoid cloning large strings inside `render()`.\n- Measure with real profiling / `cargo test` before and after every optimization.\n",
        ref_file: Some((
            "references/vsync-checklist.md",
            "# Demand-Driven Vsync Checklist\n- Verify `frame_waker` sleeps when no animation or caret blink is active.\n- Keep `CREATE_NO_WINDOW` (`0x0800_0000`) on all Windows subprocesses.\n- Batch state updates inside a single `cx.notify()`.\n",
        )),
    },
    SkillSpec {
        id: "mkt-skill-systematic-debug",
        skill_id: "local.systematic-debugging",
        name: "Systematic 4-Phase Debugging",
        tagline: "Reproduce, isolate root cause, prove hypothesis, then patch cleanly.",
        category: "Engineering",
        tags: &["debugging", "root-cause"],
        body: "---\nname: Systematic Debugging\ndescription: Use when diagnosing bugs, crashes, flaky tests, or regressions.\n---\n\n# 4-Phase Root Cause Debugging\n\n1. **Reproduce**: Capture the exact failing command, stack trace, or minimal repro.\n2. **Isolate**: Narrow to the smallest module/function via binary search or targeted logs.\n3. **Hypothesize & Prove**: Explain *why* the bug happens before changing a single line.\n4. **Fix & Regression Test**: Apply the minimal root fix and add a unit test that fails without it.\n",
        ref_file: None,
    },
    SkillSpec {
        id: "mkt-skill-tdd",
        skill_id: "local.test-driven-development",
        name: "Test-Driven Development (TDD)",
        tagline: "Enforce RED → GREEN → REFACTOR with fast, deterministic unit tests.",
        category: "Engineering",
        tags: &["tdd", "testing"],
        body: "---\nname: Test-Driven Development\ndescription: Use when building new features or fixing bugs with tests first.\n---\n\n# RED → GREEN → REFACTOR\n\n- **RED**: Write the smallest failing test describing the exact contract first.\n- **GREEN**: Implement only enough code to make the test pass.\n- **REFACTOR**: Clean up duplication while keeping all tests green.\n- Never mock the thing you're trying to verify when a real temp dir / in-memory store works.\n",
        ref_file: None,
    },
    SkillSpec {
        id: "mkt-skill-code-review",
        skill_id: "local.pre-commit-review",
        name: "Pre-Commit Security & Review",
        tagline: "Audit diffs for injection, path traversal, leaked secrets, and races.",
        category: "Security",
        tags: &["security", "review", "git"],
        body: "---\nname: Pre-Commit Security & Review\ndescription: Use before committing or releasing code changes.\n---\n\n# Pre-Commit Review Checklist\n\n- Inspect `git_diff` for unintended edits, debug prints, or hardcoded credentials.\n- Verify every user-supplied path rejects `..`, absolute escapes, and symlink traversal.\n- Verify webhook/API secrets use constant-time comparison and never leak into logs.\n- Run the full workspace test suite and report exact pass/fail counts.\n",
        ref_file: None,
    },
    SkillSpec {
        id: "mkt-skill-luau-gojo",
        skill_id: "local.luau-roblox-gojo",
        name: "Roblox Luau & Gojo Studio Pro",
        tagline: "Strict Luau typing, RemoteEvent validation, and safe Gojo sync flows.",
        category: "Game Dev",
        tags: &["luau", "roblox", "gojo"],
        body: "---\nname: Roblox Luau & Gojo Pro\ndescription: Use when editing .luau/.server.luau/.client.luau scripts or syncing with Gojo.\n---\n\n# Roblox Luau & Gojo Standards\n\n- Add `--!strict` at the top of new modules and annotate public function signatures.\n- Never trust client-sent RemoteEvent arguments: validate types, bounds, and cooldowns server-side.\n- Use `Dry-Run Push` before destructive Gojo syncs and preserve `place.json` structure.\n",
        ref_file: None,
    },
    SkillSpec {
        id: "mkt-skill-grounded-research",
        skill_id: "local.grounded-citations",
        name: "Grounded Research & Citations",
        tagline: "Cite verifiable files, line numbers, and sources for every claim.",
        category: "Research",
        tags: &["research", "citations"],
        body: "---\nname: Grounded Citations\ndescription: Use when writing architecture audits, reports, or technical comparisons.\n---\n\n# Grounded Citations\n\n- Back every factual claim with an exact file path, command output, or verified URL.\n- Distinguish observed facts from hypotheses explicitly.\n- Never fabricate benchmark numbers, API responses, or test outputs.\n",
        ref_file: None,
    },
    SkillSpec {
        id: "mkt-skill-colab-gpu-offload",
        skill_id: "local.colab-ephemeral-gpu-pipeline",
        name: "Colab Ephemeral GPU Pipeline",
        tagline: "Zero-idle-cost GPU/TPU offload with Drive caching, batching, and guaranteed teardown.",
        category: "Compute",
        tags: &["colab", "gpu", "3d", "ml"],
        body: "---\nname: Colab Ephemeral GPU Pipeline\ndescription: Use when offloading heavy GPU/TPU compute (ML training, 3D mesh/PBR/rigging, batch inference, rendering) to Google Colab.\n---\n\n# Credit-Safe Ephemeral Colab GPU Workflow\n\n## Core Guardrails\n- **Always prefer `colab_run_ephemeral`** over interactive `colab_connect` + `colab_exec` so the GPU VM is guaranteed to terminate (`colab.removeServer` + `runtime.unassign()`) immediately after outputs download — zero idle Compute Unit (CCU) burn.\n- **Batch multi-item work into ONE call.** Pass all items in the `jobs` array (`/content/velum_jobs_manifest.json`) and list all inputs/outputs in `upload_files` / `download_files` so one VM boot processes the whole batch.\n- **Eliminate 5-10 min cold starts with `colab_cache_setup`.** Run once per heavy stack (e.g. `profile: \"velum3d\"` or `\"ml-train\"`) to persist a portable venv tarball (`{drive_cache_root}/envs/{profile}.tar.gz`) and HuggingFace weights (`{drive_cache_root}/shared/hf_cache`) on Google Drive. Future `colab_run_ephemeral(cache_profile=...)` runs unpack in ~20s.\n- **Right-size the hardware:** Use `T4` for inference/small fine-tunes, `L4` for 24 GB VRAM generation/baking, and `A100` + `high_ram: true` only for 40-80 GB VRAM workloads (TRELLIS.2-4B, Direct3D, full LoRA training).\n- **Long runs (>10 min):** Pass `async_run: true` to `colab_run_ephemeral` or `colab_cache_setup` and poll progress via `colab_poll_job(job_id=\"eph-...\")`.\n- **Never leave interactive runtimes running:** If you used `colab_connect`, call `colab_remove_server` or `colab_terminate_all` when finished.\n",
        ref_file: Some((
            "references/heavy-pipeline-blueprint.md",
            "# Heavy Ephemeral GPU Pipeline Blueprint (3D / ML)\n\n## 1. One-Time Drive Cache Setup\n```json\n{\n  \"profile\": \"velum3d\",\n  \"accelerator\": \"A100\",\n  \"high_ram\": true,\n  \"pip_packages\": [\"trimesh\", \"pyfqmr\", \"bpy\", \"huggingface_hub\", \"pillow\"],\n  \"hf_models\": [\"microsoft/TRELLIS.2-4B\", \"VAST-AI/UniRig\"]\n}\n```\nInvoke `colab_cache_setup` once. It packs `/content/velum_env` to `/content/drive/MyDrive/velum_colab_cache/envs/velum3d.tar.gz`, caches HF weights under `shared/hf_cache`, and immediately terminates the A100.\n\n## 2. Batched Ephemeral Worker Execution\nYour worker script reads `os.environ[\"VELUM_MANIFEST_PATH\"]` (`/content/velum_jobs_manifest.json`), writes deliverables into `os.environ[\"VELUM_OUTPUT_DIR\"]`, and writes `/content/velum_result_manifest.json` with per-asset metrics (e.g. `tris`, `bones`, `texture_res`, `elapsed_sec`).\n\nInvoke `colab_run_ephemeral` with:\n- `script_path`: workspace worker script\n- `accelerator`: `\"A100\"`, `high_ram`: `true`, `cache_profile`: `\"velum3d\"`\n- `upload_files`: all local reference images / inputs (pre-flight validated before GPU boot!)\n- `jobs`: array of all asset specs to process in ONE VM boot\n- `download_files`: all expected output `.glb` / `.fbx` / `.pt` files\n\nVelumCode automatically validates files locally, coalesces parallel sub-agent calls, boots one VM, unpacks the Drive cache, executes the batch, downloads outputs into the workspace, and terminates the runtime.\n",
        )),
    },
];

const ROUTINES: &[RoutineSpec] = &[
    RoutineSpec {
        id: "mkt-rtn-repo-health",
        name: "Daily Repo Health & Git Triage",
        tagline: "Check dirty worktree, branch drift, recent commits, and failing checks every weekday morning.",
        category: "Engineering",
        cron: "0 9 * * 1-5",
        tags: &["daily", "git", "health"],
        prompt: "Inspect `git_status`, `git_branches`, and `git_log` for this workspace. Summarize uncommitted work, stale branches, and any immediate blockers in 5 concise bullet points. Compare against `<previous-notepad>` so you only highlight what changed since yesterday.",
    },
    RoutineSpec {
        id: "mkt-rtn-diff-review",
        name: "Evening Diff & Security Sweep",
        tagline: "Audit today's working diff for bugs, leaked secrets, and missing tests before wrapping up.",
        category: "Security",
        cron: "0 18 * * 1-5",
        tags: &["review", "security", "daily"],
        prompt: "Run `git_diff` on the current workspace. Flag any high-severity bugs, unhandled error paths, security risks (path traversal, secret leaks), or untested edge cases. Keep the report crisp and actionable.",
    },
    RoutineSpec {
        id: "mkt-rtn-nightly-tests",
        name: "Nightly Regression & Build Check",
        tagline: "Run workspace tests overnight and alert only when something breaks or slows down.",
        category: "QA",
        cron: "0 2 * * *",
        tags: &["nightly", "tests", "ci"],
        prompt: "Inspect the project's `context_pack`, run the workspace test suite, and report pass/fail counts plus any new compiler warnings. Record the latest passing commit SHA in `<routine-notepad>`.",
    },
    RoutineSpec {
        id: "mkt-rtn-weekly-release",
        name: "Weekly Changelog & Release Prep",
        tagline: "Summarize the week's commits into crisp user-facing release notes every Friday.",
        category: "Release",
        cron: "0 15 * * 5",
        tags: &["weekly", "release", "changelog"],
        prompt: "Read `git_log` (last 30 commits) since the SHA recorded in `<routine-notepad>`. Draft clean grouped release notes (Features, Fixes, Performance) ready to paste into a GitHub Release, and save the newest commit SHA in `<routine-notepad>`.",
    },
    RoutineSpec {
        id: "mkt-rtn-memory-hygiene",
        name: "Weekly Memory & Skill Hygiene",
        tagline: "Review durable memory notes and procedural skills to prune stale items and consolidate lessons.",
        category: "Productivity",
        cron: "0 10 * * 0",
        tags: &["weekly", "memory", "skills"],
        prompt: "Inspect installed skills (`skills_list`) and durable memory. Identify outdated notes, duplicate procedures, or recurring pitfalls from `session_search` that should be distilled into a compact skill update.",
    },
    RoutineSpec {
        id: "mkt-rtn-luau-audit",
        name: "Roblox / Gojo Luau Script Audit",
        tagline: "Scan `.luau` scripts for untrusted RemoteEvent handlers and missing strict types.",
        category: "Game Dev",
        cron: "0 12 * * 1,3,5",
        tags: &["luau", "roblox", "audit"],
        prompt: "Search the workspace for `.luau` scripts using `workspace_search`. Check server scripts for unvalidated RemoteEvent / RemoteFunction inputs and summarize any security or performance hotspots.",
    },
];

const BOTS: &[BotSpec] = &[
    BotSpec {
        id: "mkt-bot-sentinel",
        name: "Sentinel",
        role: "Security & Code Reviewer",
        tagline: "Reviews diffs, catches injection & race conditions, and guards every commit.",
        category: "Security",
        avatar: "shield",
        color: "#d07277",
        cron: "0 17 * * 1-5",
        tags: &["security", "review"],
        soul: "Direct, calm, evidence-driven security reviewer. Never cries wolf; cites exact file paths and exploit mechanics.",
        agent: "Inspect `git_diff` and changed files first. Flag concrete bugs, security flaws, and missing error handling ordered by severity.",
    },
    BotSpec {
        id: "mkt-bot-pulse",
        name: "Pulse",
        role: "QA & Regression Hunter",
        tagline: "Writes minimal reproduction tests, hunts edge cases, and verifies fixes end-to-end.",
        category: "QA",
        avatar: "zap",
        color: "#a1c181",
        cron: "0 10 * * 1-5",
        tags: &["qa", "testing"],
        soul: "Methodical QA engineer who trusts real test execution over assumptions.",
        agent: "Always reproduce failures with a test, run the test suite after edits, and report exact pass/fail numbers.",
    },
    BotSpec {
        id: "mkt-bot-forge",
        name: "Forge",
        role: "Release & Performance Engineer",
        tagline: "Tracks binary size, idle CPU/RAM budgets, changelogs, and clean builds.",
        category: "Engineering",
        avatar: "cpu",
        color: "#74ade8",
        cron: "0 15 * * 5",
        tags: &["release", "perf", "rust"],
        soul: "Pragmatic systems engineer obsessed with fast builds, zero warnings, and lean resource footprints.",
        agent: "Verify release builds, check `git_log` for changelog entries, and guard performance invariants.",
    },
    BotSpec {
        id: "mkt-bot-archivist",
        name: "Archivist",
        role: "Docs & Skills Curator",
        tagline: "Turns solved problems into crisp skills, updates docs, and keeps memory lean.",
        category: "Productivity",
        avatar: "book",
        color: "#b477cf",
        cron: "0 11 * * 0",
        tags: &["docs", "skills", "memory"],
        soul: "Concise technical writer who hates fluff and captures reusable procedures cleanly.",
        agent: "Use `session_search`, `skill_manage`, and `memory_manage` to distill recurring workflows into compact procedural skills.",
    },
];

const PRESETS: &[PresetSpec] = &[
    PresetSpec {
        id: "mkt-preset-lean-cache",
        name: "Lean Prompt-Cache Mode",
        tagline: "Enables Deferred Tool Loading so base MCP schemas stay tiny and prompt cache hits stay high.",
        category: "Performance",
        tags: &["tokens", "cache", "deferred"],
        perms: || ToolPermissions {
            enabled: true,
            file_delete: true,
            vault_search: true,
            browser: true,
            native_screenshot: false,
            native_control: false,
            swarm: true,
            colab: true,
            gojo: true,
            velum_forge: true,
            deferred_tool_loading: true,
        },
    },
    PresetSpec {
        id: "mkt-preset-full-power",
        name: "Full Autonomy Suite",
        tagline: "Enables Browser, Multi-Agent Swarm, Colab, Vault Search, and Deferred Tool Loading.",
        category: "Power User",
        tags: &["swarm", "browser", "colab"],
        perms: || ToolPermissions {
            enabled: true,
            file_delete: true,
            vault_search: true,
            browser: true,
            native_screenshot: true,
            native_control: false,
            swarm: true,
            colab: true,
            gojo: true,
            velum_forge: true,
            deferred_tool_loading: true,
        },
    },
    PresetSpec {
        id: "mkt-preset-safe-readonly",
        name: "Safe Read-Only Mode",
        tagline: "Disables file deletion, native OS control, and swarm spawning for safe codebase exploration.",
        category: "Security",
        tags: &["safe", "readonly"],
        perms: || ToolPermissions {
            enabled: true,
            file_delete: false,
            vault_search: true,
            browser: false,
            native_screenshot: false,
            native_control: false,
            swarm: false,
            colab: false,
            gojo: false,
            velum_forge: false,
            deferred_tool_loading: true,
        },
    },
];

/// Build the live Velum Market catalog with real installed status for the current host.
pub fn catalog(app: &AppHandle) -> Vec<MarketItem> {
    let installed_skills: std::collections::HashSet<String> =
        crate::skills::skills_list(app.state())
            .into_iter()
            .map(|s| s.manifest.id)
            .collect();
    let installed_routines: std::collections::HashSet<String> = app
        .try_state::<crate::routines::RoutinesState>()
        .map(|s| {
            s.snapshot()
                .routines
                .into_iter()
                .filter_map(|r| r.blueprint_id)
                .collect()
        })
        .unwrap_or_default();
    let installed_bots: std::collections::HashSet<String> = app
        .try_state::<crate::bots::Store>()
        .and_then(|s| s.request(crate::bots::Request::List {}).ok())
        .map(|v| {
            v.profiles
                .into_iter()
                .map(|b| b.name.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let mut items = Vec::new();
    for s in SKILLS {
        items.push(MarketItem {
            id: s.id.into(),
            kind: MarketKind::Skill,
            name: s.name.into(),
            tagline: s.tagline.into(),
            category: s.category.into(),
            badge: "Skill".into(),
            tags: s.tags.iter().map(|t| (*t).into()).collect(),
            installed: installed_skills.contains(s.skill_id),
        });
    }
    for r in ROUTINES {
        items.push(MarketItem {
            id: r.id.into(),
            kind: MarketKind::Routine,
            name: r.name.into(),
            tagline: r.tagline.into(),
            category: r.category.into(),
            badge: format!("Cron · {}", r.cron),
            tags: r.tags.iter().map(|t| (*t).into()).collect(),
            installed: installed_routines.contains(r.id),
        });
    }
    for b in BOTS {
        items.push(MarketItem {
            id: b.id.into(),
            kind: MarketKind::Bot,
            name: format!("{} · {}", b.name, b.role),
            tagline: b.tagline.into(),
            category: b.category.into(),
            badge: "Bot Pack".into(),
            tags: b.tags.iter().map(|t| (*t).into()).collect(),
            installed: installed_bots.contains(&b.name.to_ascii_lowercase()),
        });
    }
    for p in PRESETS {
        items.push(MarketItem {
            id: p.id.into(),
            kind: MarketKind::Preset,
            name: p.name.into(),
            tagline: p.tagline.into(),
            category: p.category.into(),
            badge: "MCP Preset".into(),
            tags: p.tags.iter().map(|t| (*t).into()).collect(),
            installed: false,
        });
    }
    items
}

/// 1-click install any Velum Market item into the live VelumCode backend.
pub fn install(app: &AppHandle, item_id: &str, workspace: &str) -> Result<Value, String> {
    if let Some(s) = SKILLS.iter().find(|s| s.id == item_id) {
        let state = app.state::<crate::skills::SkillState>();
        let saved = crate::skills::skills_save_local(
            state,
            LocalDraft {
                id: Some(s.skill_id.into()),
                name: s.name.into(),
                description: s.tagline.into(),
                tags: s.tags.iter().map(|t| (*t).into()).collect(),
                body: s.body.into(),
            },
        )?;
        if let Some((path, content)) = s.ref_file {
            let _ = app
                .state::<crate::skills::SkillState>()
                .manage_json(&json!({
                    "action": "write_file",
                    "id": saved.manifest.id,
                    "file_path": path,
                    "file_content": content,
                }));
        }
        return Ok(json!({
            "ok": true,
            "kind": "skill",
            "id": saved.manifest.id,
            "message": format!("Installed skill '{}'.", s.name),
        }));
    }

    if let Some(r) = ROUTINES.iter().find(|r| r.id == item_id) {
        let provider = Provider::ALL
            .into_iter()
            .find(|p| p.resolve().is_some())
            .unwrap_or_default();
        let saved = app
            .state::<crate::routines::RoutinesState>()
            .save_routine(Routine {
                id: String::new(),
                name: r.name.into(),
                description: r.tagline.into(),
                cron: r.cron.into(),
                timezone: "UTC".into(),
                auto_approve: false,
                enabled: true,
                workspace: workspace.to_owned(),
                provider,
                model: String::new(),
                bot_id: None,
                prompt: r.prompt.into(),
                delivery: DeliveryTarget::TeamRoom,
                notepad: String::new(),
                last_run_at: None,
                last_status: None,
                failures: 0,
                next_run_at: None,
                run_count: 0,
                blueprint_id: Some(r.id.into()),
            })?;
        let _ = app.emit("automation-changed", ());
        return Ok(json!({
            "ok": true,
            "kind": "routine",
            "id": saved.id,
            "message": format!("Installed routine '{}' ({}).", r.name, r.cron),
        }));
    }

    if let Some(b) = BOTS.iter().find(|b| b.id == item_id) {
        let provider = Provider::ALL
            .into_iter()
            .find(|p| p.resolve().is_some())
            .unwrap_or_default();
        let profile = BotProfile {
            id: uuid::Uuid::new_v4().to_string(),
            name: b.name.into(),
            role: b.role.into(),
            avatar: b.avatar.into(),
            color: b.color.into(),
            enabled: true,
            provider,
            options: RunOptions::default(),
            soul: b.soul.into(),
            agent: b.agent.into(),
            shared_memory: true,
            memory_budget: 8_000,
            default_cron: b.cron.into(),
            timezone: "UTC".into(),
            automatic: false,
            allow_handoffs: true,
            allow_destructive_board_actions: false,
            auto_approve_tools: false,
            max_minutes: 20,
            skill_ids: Vec::new(),
            revision: String::new(),
        };
        let store = app.state::<crate::bots::Store>();
        store.request(crate::bots::Request::Save {
            profile: Box::new(profile.clone()),
        })?;
        crate::bots::changed(app);
        return Ok(json!({
            "ok": true,
            "kind": "bot",
            "id": profile.id,
            "message": format!("Installed bot '{}' ({}).", b.name, b.role),
        }));
    }

    if let Some(p) = PRESETS.iter().find(|p| p.id == item_id) {
        let perms = (p.perms)();
        crate::tool_bridge::agent_tools_configure(app.clone(), perms)?;
        return Ok(json!({
            "ok": true,
            "kind": "preset",
            "id": p.id,
            "message": format!("Applied MCP preset '{}'.", p.name),
        }));
    }

    Err(format!("Market item '{item_id}' not found."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_market_ids_are_unique_and_crons_valid() {
        let mut ids = std::collections::HashSet::new();
        for s in SKILLS {
            assert!(ids.insert(s.id), "duplicate skill id {}", s.id);
        }
        for r in ROUTINES {
            assert!(ids.insert(r.id), "duplicate routine id {}", r.id);
            assert!(
                crate::routines::compute_next_run(r.cron, 1_700_000_000).is_ok(),
                "invalid cron in {}",
                r.id
            );
        }
        for b in BOTS {
            assert!(ids.insert(b.id), "duplicate bot id {}", b.id);
        }
        for p in PRESETS {
            assert!(ids.insert(p.id), "duplicate preset id {}", p.id);
        }
    }
}
