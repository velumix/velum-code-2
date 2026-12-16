//! Shared test harness for VelumCode 2.0.
//!
//! Provides isolated sandboxes (`TestEnv`), git repository fixtures (`GitRepo`),
//! multi-step `Scenario` runners with structured JSON reporting, black-box
//! process/MCP probes (`ProcessProbe`, `McpStdioSession`), and reusable
//! contract assertions (`assert_json_subset`, `assert_beads_store_invariants`).

pub mod contracts;
pub mod env;
pub mod process;
pub mod scenario;

pub use contracts::{assert_beads_store_invariants, assert_json_subset, BeadsStoreSummary};
pub use env::{GitRepo, TestEnv};
pub use process::{CommandOutcome, McpStdioSession, ProcessProbe};
pub use scenario::{Scenario, ScenarioReport, StepRecord};
