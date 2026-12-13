//! Host desktop UI bridge so any agent turn (via Velum MCP tools) can focus
//! panes, inspect the embedded ConPTY terminal, drive Split Preview, and render
//! interactive inline artifact cards directly inside the GPUI transcript.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ArtifactAction {
    pub label: String,
    /// When clicked in GPUI, sends this prompt back as the user's next turn.
    #[serde(default)]
    pub send_prompt: Option<String>,
    /// Optional workspace-relative file path to open in the editor.
    #[serde(default)]
    pub open_path: Option<String>,
    /// Optional 1-based line number when opening `open_path`.
    #[serde(default)]
    pub line: Option<usize>,
    /// Optional URL or HTML path to open in Split Preview.
    #[serde(default)]
    pub preview_url: Option<String>,
    /// Visual emphasis: "primary" | "default" | "danger".
    #[serde(default)]
    pub style: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ArtifactMetric {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub tone: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ArtifactCard {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    /// Markdown or plain text body rendered inside the card.
    #[serde(default)]
    pub body: String,
    /// Optional key-value metric pills.
    #[serde(default)]
    pub metrics: Vec<ArtifactMetric>,
    /// Optional HTML file path to launch in Split Preview with one click.
    #[serde(default)]
    pub preview_path: Option<String>,
    /// Interactive action buttons rendered along the card footer.
    #[serde(default)]
    pub actions: Vec<ArtifactAction>,
}

/// Callback implemented by `app/` (GPUI shell) to execute host UI requests
/// (`ui_focus_pane`, `ui_read_terminal`, `ui_preview`).
pub type UiHandler = Arc<dyn Fn(&str, &Path, &Value) -> Result<Value, String> + Send + Sync>;

static UI_HANDLER: OnceLock<Mutex<Option<UiHandler>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<UiHandler>> {
    UI_HANDLER.get_or_init(|| Mutex::new(None))
}

pub fn register_handler(handler: UiHandler) {
    *slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handler);
}

pub fn available() -> bool {
    slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some()
}

pub fn invoke(tool: &str, workspace: &Path, args: &Value) -> Result<Value, String> {
    let handler = slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .ok_or_else(|| "Desktop UI bridge is not connected in headless mode.".to_string())?;
    handler(tool, workspace, args)
}
