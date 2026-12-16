use crate::env::TestEnv;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

/// Timing and outcome record for a single named step in a [`Scenario`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepRecord {
    pub name: String,
    pub status: String,
    pub duration_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Structured scenario execution report emitted when `VELUM_TEST_REPORT_DIR` is set.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub name: String,
    pub tier: String,
    pub passed: bool,
    pub duration_ms: u128,
    pub finished_at: String,
    pub sandbox_root: String,
    pub steps: Vec<StepRecord>,
}

/// Multi-step scenario runner with isolated sandbox lifecycle, step-level
/// failure diagnostics, and optional structured JSON reporting.
pub struct Scenario {
    name: String,
    tier: String,
    env: TestEnv,
    started_at: Instant,
    steps: Vec<StepRecord>,
    finished: bool,
}

impl Scenario {
    pub fn new(name: impl Into<String>, tier: impl Into<String>) -> Self {
        let name = name.into();
        let tier = tier.into();
        let env = TestEnv::new(&name);
        Self {
            name,
            tier,
            env,
            started_at: Instant::now(),
            steps: Vec::new(),
            finished: false,
        }
    }

    pub fn env(&self) -> &TestEnv {
        &self.env
    }

    pub fn env_mut(&mut self) -> &mut TestEnv {
        &mut self.env
    }

    /// Runs a fallible step, recording its timing and surfacing the full step
    /// trace plus preserved sandbox location on error.
    pub fn step<T, E, F>(&mut self, label: impl Into<String>, f: F) -> T
    where
        E: std::fmt::Display,
        F: FnOnce(&TestEnv) -> Result<T, E>,
    {
        let label = label.into();
        let step_start = Instant::now();
        match f(&self.env) {
            Ok(value) => {
                self.steps.push(StepRecord {
                    name: label,
                    status: "pass".into(),
                    duration_ms: step_start.elapsed().as_millis(),
                    error: None,
                });
                value
            }
            Err(err) => {
                let msg = err.to_string();
                self.steps.push(StepRecord {
                    name: label.clone(),
                    status: "fail".into(),
                    duration_ms: step_start.elapsed().as_millis(),
                    error: Some(msg.clone()),
                });
                let report = self.build_report(false);
                self.persist_report(&report);
                self.finished = true;
                panic!(
                    "Scenario '{}' [{}] failed at step '{}': {}\nSandbox preserved at: {}\nCompleted steps: {:?}",
                    self.name,
                    self.tier,
                    label,
                    msg,
                    self.env.root().display(),
                    self.steps
                        .iter()
                        .map(|s| format!("{} ({}, {}ms)", s.name, s.status, s.duration_ms))
                        .collect::<Vec<_>>()
                );
            }
        }
    }

    /// Marks the scenario complete and emits a structured JSON report when
    /// `VELUM_TEST_REPORT_DIR` is configured.
    pub fn finish(mut self) -> ScenarioReport {
        let report = self.build_report(true);
        self.persist_report(&report);
        self.finished = true;
        report
    }

    fn build_report(&self, passed: bool) -> ScenarioReport {
        ScenarioReport {
            name: self.name.clone(),
            tier: self.tier.clone(),
            passed,
            duration_ms: self.started_at.elapsed().as_millis(),
            finished_at: Utc::now().to_rfc3339(),
            sandbox_root: self.env.root().to_string_lossy().into_owned(),
            steps: self.steps.clone(),
        }
    }

    fn persist_report(&self, report: &ScenarioReport) {
        let Some(dir) = std::env::var_os("VELUM_TEST_REPORT_DIR").map(PathBuf::from) else {
            return;
        };
        let scenarios_dir = dir.join("scenarios");
        if fs::create_dir_all(&scenarios_dir).is_err() {
            return;
        }
        let filename: String = self
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let path = scenarios_dir.join(format!("{}_{}.json", self.tier, filename));
        if let Ok(json) = serde_json::to_string_pretty(report) {
            let _ = fs::write(path, json);
        }
    }
}

impl Drop for Scenario {
    fn drop(&mut self) {
        if !self.finished {
            let report = self.build_report(!std::thread::panicking());
            self.persist_report(&report);
            self.finished = true;
        }
    }
}
