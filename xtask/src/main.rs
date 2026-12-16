//! Unified test system runner for VelumCode 2.0.
//!
//! Usage:
//!   cargo test-sys [--tier fast|unit|contracts|smoke|all] [--lint] [--ci]
//!                  [--list] [--filter <SUBSTR>] [--keep-sandbox] [--nocapture]
//!                  [--report-dir <DIR>]

use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Tier {
    Unit,
    Contracts,
    Smoke,
}

impl Tier {
    fn as_str(self) -> &'static str {
        match self {
            Tier::Unit => "unit",
            Tier::Contracts => "contracts",
            Tier::Smoke => "smoke",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SuiteSpec {
    id: &'static str,
    tier: Tier,
    package: &'static str,
    target_args: &'static [&'static str],
    description: &'static str,
}

const SUITES: &[SuiteSpec] = &[
    SuiteSpec {
        id: "backend-unit",
        tier: Tier::Unit,
        package: "velum-code",
        target_args: &["--lib", "--bins"],
        description: "Fast backend module & vbd unit tests",
    },
    SuiteSpec {
        id: "app-unit",
        tier: Tier::Unit,
        package: "velum-code-2",
        target_args: &["--bins"],
        description: "Fast GPUI shell module unit tests",
    },
    SuiteSpec {
        id: "backend-contracts",
        tier: Tier::Contracts,
        package: "velum-code",
        target_args: &["--test", "contracts"],
        description: "End-to-end Beads, Convoy DAG, Worktree & vbd CLI contracts",
    },
    SuiteSpec {
        id: "app-smoke",
        tier: Tier::Smoke,
        package: "velum-code-2",
        target_args: &["--test", "smoke"],
        description: "Isolated binary MCP stdio handshake, theme assets & UI boundary contracts",
    },
];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SuiteResult {
    id: String,
    tier: String,
    passed: bool,
    tests_passed: usize,
    tests_failed: usize,
    tests_ignored: usize,
    duration_ms: u128,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LintResult {
    name: String,
    passed: bool,
    duration_ms: u128,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SystemReport {
    generated_at: String,
    tier_selection: String,
    filter: Option<String>,
    overall_passed: bool,
    total_duration_ms: u128,
    lint: Vec<LintResult>,
    suites: Vec<SuiteResult>,
    scenarios: Vec<serde_json::Value>,
}

struct CliConfig {
    tier_selection: String,
    tiers: Vec<Tier>,
    run_lint: bool,
    list_only: bool,
    filter: Option<String>,
    keep_sandbox: bool,
    nocapture: bool,
    report_dir: PathBuf,
}

fn usage() -> &'static str {
    "VelumCode 2.0 Test System (xtask)

USAGE:
  cargo xtask test [OPTIONS]
  cargo test-sys [OPTIONS]

OPTIONS:
  --tier <fast|unit|contracts|smoke|all>
                        Suite tier to run (default: fast = unit + contracts)
  --lint                Run cargo fmt --check and cargo clippy (-D warnings) first
  --ci                  Strict CI mode (equivalent to --lint --tier all)
  --list                List registered suites and discovered tests
  --filter <PATTERN>    Filter test names passed to each suite
  --keep-sandbox        Set VELUM_TEST_KEEP=1 to preserve sandboxes after runs
  --nocapture           Stream test stdout/stderr live
  --report-dir <DIR>    Directory for JSON/Markdown reports (default: target/test-reports)
  -h, --help            Show this help message"
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live inside workspace root")
        .to_path_buf()
}

fn parse_args() -> Result<Option<CliConfig>, String> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!("{}", usage());
        return Ok(None);
    }
    if args[0] == "test" {
        args.remove(0);
    } else {
        return Err(format!(
            "unknown xtask subcommand `{}` (expected `test`)",
            args[0]
        ));
    }

    let mut tier_selection = "fast".to_owned();
    let mut run_lint = false;
    let mut list_only = false;
    let mut filter = None;
    let mut keep_sandbox = false;
    let mut nocapture = false;
    let mut report_dir = workspace_root().join("target").join("test-reports");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(None);
            }
            "--tier" => {
                i += 1;
                tier_selection = args
                    .get(i)
                    .ok_or_else(|| "--tier requires a value".to_owned())?
                    .to_ascii_lowercase();
            }
            "--lint" => run_lint = true,
            "--ci" => {
                run_lint = true;
                tier_selection = "all".to_owned();
            }
            "--list" => list_only = true,
            "--filter" => {
                i += 1;
                filter = Some(
                    args.get(i)
                        .ok_or_else(|| "--filter requires a value".to_owned())?
                        .clone(),
                );
            }
            "--keep-sandbox" => keep_sandbox = true,
            "--nocapture" => nocapture = true,
            "--report-dir" => {
                i += 1;
                report_dir = PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| "--report-dir requires a value".to_owned())?,
                );
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
        i += 1;
    }

    let tiers = match tier_selection.as_str() {
        "fast" => vec![Tier::Unit, Tier::Contracts],
        "unit" => vec![Tier::Unit],
        "contracts" => vec![Tier::Contracts],
        "smoke" => vec![Tier::Smoke],
        "all" => vec![Tier::Unit, Tier::Contracts, Tier::Smoke],
        other => {
            return Err(format!(
                "invalid tier `{other}` (expected fast|unit|contracts|smoke|all)"
            ))
        }
    };

    Ok(Some(CliConfig {
        tier_selection,
        tiers,
        run_lint,
        list_only,
        filter,
        keep_sandbox,
        nocapture,
        report_dir,
    }))
}

fn cargo_bin() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn run_lint_step(root: &Path, name: &str, args: &[&str]) -> LintResult {
    println!("==> [lint] {name}");
    let start = Instant::now();
    let status = Command::new(cargo_bin())
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .status();
    let passed = matches!(status, Ok(s) if s.success());
    LintResult {
        name: name.to_owned(),
        passed,
        duration_ms: start.elapsed().as_millis(),
    }
}

fn parse_test_counts(output: &str) -> (usize, usize, usize) {
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut ignored = 0usize;
    for line in output.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("test result:") {
            continue;
        }
        for part in trimmed.split(';') {
            let tokens: Vec<&str> = part.split_whitespace().collect();
            for pair in tokens.windows(2) {
                if let Ok(n) = pair[0].parse::<usize>() {
                    match pair[1].trim_end_matches('.') {
                        "passed" => passed += n,
                        "failed" => failed += n,
                        "ignored" => ignored += n,
                        _ => {}
                    }
                }
            }
        }
    }
    (passed, failed, ignored)
}

fn list_suites(root: &Path, cfg: &CliConfig) -> ExitCode {
    println!(
        "{:<20} {:<10} {:<14} DESCRIPTION",
        "SUITE", "TIER", "PACKAGE"
    );
    println!("{}", "-".repeat(84));
    for suite in SUITES.iter().filter(|s| cfg.tiers.contains(&s.tier)) {
        println!(
            "{:<20} {:<10} {:<14} {}",
            suite.id,
            suite.tier.as_str(),
            suite.package,
            suite.description
        );
        let mut cmd = Command::new(cargo_bin());
        cmd.current_dir(root)
            .arg("test")
            .arg("-p")
            .arg(suite.package)
            .args(suite.target_args)
            .arg("--")
            .arg("--list");
        if let Some(ref filter) = cfg.filter {
            cmd.arg(filter);
        }
        if let Ok(out) = cmd.output() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let count = stdout
                .lines()
                .filter(|line| line.trim_end().ends_with(": test"))
                .count();
            println!("    discovered: {count} tests");
        }
    }
    ExitCode::SUCCESS
}

fn run_suite(root: &Path, suite: &SuiteSpec, cfg: &CliConfig) -> SuiteResult {
    println!(
        "\n==> [{}] {} ({})",
        suite.tier.as_str(),
        suite.id,
        suite.description
    );
    let start = Instant::now();
    let mut cmd = Command::new(cargo_bin());
    cmd.current_dir(root)
        .arg("test")
        .arg("-p")
        .arg(suite.package)
        .args(suite.target_args)
        .env("VELUM_TEST_REPORT_DIR", &cfg.report_dir);
    if cfg.keep_sandbox {
        cmd.env("VELUM_TEST_KEEP", "1");
    }
    cmd.arg("--");
    if let Some(ref filter) = cfg.filter {
        cmd.arg(filter);
    }
    if cfg.nocapture {
        cmd.arg("--nocapture");
    }

    let out = cmd.output().unwrap_or_else(|e| {
        panic!("failed executing cargo test for {}: {e}", suite.id);
    });
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let (tests_passed, tests_failed, tests_ignored) = parse_test_counts(&stdout);
    let passed = out.status.success();

    if !passed || cfg.nocapture {
        if !stdout.trim().is_empty() {
            print!("{stdout}");
        }
        if !stderr.trim().is_empty() {
            eprint!("{stderr}");
        }
    } else {
        println!(
            "    PASS: {} passed, {} failed, {} ignored ({} ms)",
            tests_passed,
            tests_failed,
            tests_ignored,
            start.elapsed().as_millis()
        );
    }

    SuiteResult {
        id: suite.id.to_owned(),
        tier: suite.tier.as_str().to_owned(),
        passed,
        tests_passed,
        tests_failed,
        tests_ignored,
        duration_ms: start.elapsed().as_millis(),
    }
}

fn collect_scenarios(report_dir: &Path) -> Vec<serde_json::Value> {
    let dir = report_dir.join("scenarios");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(entry.path()) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                items.push(val);
            }
        }
    }
    items.sort_by(|a, b| {
        let ka = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let kb = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        ka.cmp(kb)
    });
    items
}

fn write_reports(report_dir: &Path, report: &SystemReport) {
    if fs::create_dir_all(report_dir).is_err() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(report) {
        let _ = fs::write(report_dir.join("latest.json"), json);
    }

    let mut md = String::new();
    md.push_str("# VelumCode 2.0 Test System Report\n\n");
    md.push_str(&format!(
        "- **Status**: {}\n- **Tier**: `{}`\n- **Duration**: {} ms\n- **Generated**: {}\n\n",
        if report.overall_passed {
            "PASS"
        } else {
            "FAIL"
        },
        report.tier_selection,
        report.total_duration_ms,
        report.generated_at
    ));
    if !report.lint.is_empty() {
        md.push_str("## Lint Gates\n\n| Check | Status | Duration |\n|---|---|---|\n");
        for l in &report.lint {
            md.push_str(&format!(
                "| {} | {} | {} ms |\n",
                l.name,
                if l.passed { "PASS" } else { "FAIL" },
                l.duration_ms
            ));
        }
        md.push('\n');
    }
    md.push_str(
        "## Test Suites\n\n| Suite | Tier | Status | Passed | Failed | Ignored | Duration |\n|---|---|---|---:|---:|---:|---:|\n",
    );
    for s in &report.suites {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} ms |\n",
            s.id,
            s.tier,
            if s.passed { "PASS" } else { "FAIL" },
            s.tests_passed,
            s.tests_failed,
            s.tests_ignored,
            s.duration_ms
        ));
    }
    if !report.scenarios.is_empty() {
        md.push_str("\n## Scenario Traces\n\n");
        for sc in &report.scenarios {
            let name = sc.get("name").and_then(|v| v.as_str()).unwrap_or("unknown");
            let tier = sc.get("tier").and_then(|v| v.as_str()).unwrap_or("");
            let passed = sc.get("passed").and_then(|v| v.as_bool()).unwrap_or(false);
            let ms = sc.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
            let steps = sc
                .get("steps")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            md.push_str(&format!(
                "- `{name}` (`{tier}`): **{}** ({steps} steps, {ms} ms)\n",
                if passed { "PASS" } else { "FAIL" }
            ));
        }
    }
    let _ = fs::write(report_dir.join("latest.md"), md);
}

fn main() -> ExitCode {
    let cfg = match parse_args() {
        Ok(Some(c)) => c,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };
    let root = workspace_root();

    if cfg.list_only {
        return list_suites(&root, &cfg);
    }

    let scenarios_dir = cfg.report_dir.join("scenarios");
    let _ = fs::remove_dir_all(&scenarios_dir);
    let _ = fs::create_dir_all(&scenarios_dir);

    let total_start = Instant::now();
    let mut lint_results = Vec::new();
    if cfg.run_lint {
        lint_results.push(run_lint_step(
            &root,
            "rustfmt",
            &["fmt", "--all", "--", "--check"],
        ));
        lint_results.push(run_lint_step(
            &root,
            "clippy",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ));
    }

    let mut suite_results = Vec::new();
    for suite in SUITES.iter().filter(|s| cfg.tiers.contains(&s.tier)) {
        suite_results.push(run_suite(&root, suite, &cfg));
    }

    let scenarios = collect_scenarios(&cfg.report_dir);
    let overall_passed =
        lint_results.iter().all(|l| l.passed) && suite_results.iter().all(|s| s.passed);
    let total_duration_ms = total_start.elapsed().as_millis();

    let report = SystemReport {
        generated_at: Utc::now().to_rfc3339(),
        tier_selection: cfg.tier_selection.clone(),
        filter: cfg.filter.clone(),
        overall_passed,
        total_duration_ms,
        lint: lint_results,
        suites: suite_results,
        scenarios,
    };
    write_reports(&cfg.report_dir, &report);

    println!("\n=== VelumCode Test System Summary ===");
    println!(
        "{:<20} {:<10} {:<6} {:>7} {:>7} {:>8} {:>9}",
        "SUITE", "TIER", "STAT", "PASS", "FAIL", "IGN", "TIME"
    );
    println!("{}", "-".repeat(75));
    for s in &report.suites {
        println!(
            "{:<20} {:<10} {:<6} {:>7} {:>7} {:>8} {:>7}ms",
            s.id,
            s.tier,
            if s.passed { "PASS" } else { "FAIL" },
            s.tests_passed,
            s.tests_failed,
            s.tests_ignored,
            s.duration_ms
        );
    }
    println!(
        "\nOverall: {} ({} ms) | Reports: {}",
        if overall_passed { "PASS" } else { "FAIL" },
        total_duration_ms,
        cfg.report_dir.join("latest.md").display()
    );

    if overall_passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
