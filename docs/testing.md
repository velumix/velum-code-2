# VelumCode 2.0 Test System

VelumCode 2.0 uses a structured, 3-tier test system built on a shared harness crate (`crates/testkit`) and a unified workspace runner (`xtask`), instead of piling isolated one-off tests into production source files.

## Architecture

| Component | Location | Responsibility |
|---|---|---|
| Shared Harness | `crates/testkit` (`velum-testkit`) | Isolated sandboxes (`TestEnv`), git fixtures (`GitRepo`), multi-step `Scenario` runner with timing + JSON reports, black-box binary/MCP probes (`ProcessProbe`, `McpStdioSession`), and reusable contract assertions (`assert_json_subset`, `assert_beads_store_invariants`). |
| Unified Runner | `xtask/` (`.cargo/config.toml` aliases `cargo xtask`, `cargo test-sys`) | Runs selected tiers, enforces optional lint gates (`rustfmt` + `clippy`), aggregates per-suite counts & timings, and writes structured reports to `target/test-reports/latest.{json,md}`. |
| Tier 1 — `unit` | `backend/src/**`, `app/src/**` | Fast, pure logic tests colocated with algorithms (parsers, cron math, easing curves, theme conversion). |
| Tier 2 — `contracts` | `backend/tests/contracts.rs` | End-to-end multi-step scenarios verifying cross-module state machines & invariants (Beads + GUPP lifecycle, Convoy DAG waves, Git worktrees, black-box `vbd` CLI JSON contracts). |
| Tier 3 — `smoke` | `app/tests/smoke.rs` | Black-box compiled binary checks (`velum-code-2 --velum-tool-stdio` MCP handshake & fail-closed behavior), bundled theme/asset contracts, and architecture guardrails. |

## Running the Test System

```powershell
# Fast default (unit + contracts)
cargo test-sys

# Full verification (unit + contracts + smoke)
cargo test-sys --tier all

# Strict CI gate (rustfmt + clippy -D warnings + all tiers)
cargo test-sys --ci

# Individual tiers
cargo test-sys --tier unit
cargo test-sys --tier contracts
cargo test-sys --tier smoke

# List suites and discovered test counts
cargo test-sys --tier all --list

# Filter by substring across tiers & stream output live
cargo test-sys --tier all --filter beads --nocapture

# Preserve isolated sandboxes on disk for debugging
cargo test-sys --tier contracts --keep-sandbox
```

Every run writes:
- `target/test-reports/latest.json` — machine-readable summary + embedded scenario step traces.
- `target/test-reports/latest.md` — Markdown report (also appended to `$GITHUB_STEP_SUMMARY` in CI).

## Adding New Coverage (Instead of Piling Unit Tests)

1. **Pure algorithm or parser?** Keep a small, focused unit test in the module (`unit` tier).
2. **Cross-module workflow, store invariant, or CLI contract?** Add a `Scenario` in `backend/tests/contracts.rs` (or a new file under `backend/tests/` registered in `xtask/src/main.rs`) using `velum_testkit`:
   - Use `Scenario::new("name", "contracts")` and break workflows into named `.step(...)` blocks.
   - Use `env.init_git()`, `env.write_file(...)`, and `ProcessProbe::new(...)` instead of hand-rolling temp paths or global env mutations.
   - Assert structural invariants (`assert_beads_store_invariants`, `assert_json_subset`) so one contract guards an entire class of regressions.
3. **Desktop shell boundary, binary probe, or asset contract?** Add a `Scenario` to `app/tests/smoke.rs`.
4. **Debugging failures:** Failed scenarios automatically preserve their sandbox directory on disk and print the exact step trace and sandbox path. Pass `--keep-sandbox` (or `VELUM_TEST_KEEP=1`) to preserve passing sandboxes too.
