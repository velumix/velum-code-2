//! Debounced background filesystem watcher for the active workspace.
//!
//! Uses `notify`'s OS-native ReadDirectoryChangesW watcher on Windows so idle
//! workspaces consume 0% CPU and never wake the GPUI vsync loop. Noisy build
//! and VCS internals (`target/`, `node_modules/`, `.git/objects/`, etc.) are
//! ignored, and bursts are coalesced over a 350 ms window before emitting one
//! refresh tick to the UI thread.
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

const DEBOUNCE: Duration = Duration::from_millis(350);

/// Owns a live OS watcher + debounce thread; dropping it stops watching.
pub struct WorkspaceWatcher {
    _watcher: Option<RecommendedWatcher>,
    _stop_tx: Option<std_mpsc::Sender<()>>,
}

impl WorkspaceWatcher {
    /// Starts watching `root` recursively and sends a `()` tick on `tx` after
    /// external file changes settle. Fails softly (no-op watcher) if the path
    /// cannot be watched.
    pub fn start(root: PathBuf, tx: mpsc::UnboundedSender<()>) -> Self {
        let (raw_tx, raw_rx) = std_mpsc::channel::<()>();
        let (stop_tx, stop_rx) = std_mpsc::channel::<()>();

        let raw_tx_cb = raw_tx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            if event.paths.iter().any(|p| !should_ignore_event_path(p)) {
                let _ = raw_tx_cb.send(());
            }
        })
        .ok()
        .and_then(|mut w| {
            w.watch(&root, RecursiveMode::Recursive).ok()?;
            Some(w)
        });

        if watcher.is_none() {
            return Self {
                _watcher: None,
                _stop_tx: None,
            };
        }

        let _ = std::thread::Builder::new()
            .name("velum-fs-watcher".into())
            .spawn(move || {
                let mut deadline: Option<Instant> = None;
                loop {
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    match deadline {
                        None => match raw_rx.recv_timeout(Duration::from_millis(500)) {
                            Ok(()) => {
                                deadline = Some(Instant::now() + DEBOUNCE);
                            }
                            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                        },
                        Some(target) => {
                            let now = Instant::now();
                            if now >= target {
                                deadline = None;
                                if tx.unbounded_send(()).is_err() {
                                    break;
                                }
                            } else {
                                let wait = (target - now).min(Duration::from_millis(100));
                                match raw_rx.recv_timeout(wait) {
                                    Ok(()) => {
                                        deadline = Some(Instant::now() + DEBOUNCE);
                                    }
                                    Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                        }
                    }
                }
            });

        Self {
            _watcher: watcher,
            _stop_tx: Some(stop_tx),
        }
    }
}

/// Returns `true` for high-churn internal directories whose file events should
/// not trigger workspace reloads (build caches, package caches, git object store).
pub fn should_ignore_event_path(path: &Path) -> bool {
    let mut saw_git = false;
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            let Some(name) = os.to_str() else {
                continue;
            };
            if saw_git {
                // Allow `.git/HEAD` and `.git/index` so branch/commit changes refresh UI,
                // while ignoring noisy `.git/objects`, `.git/logs`, and lockfiles.
                if matches!(name, "HEAD" | "index") {
                    return false;
                }
                return true;
            }
            if name.eq_ignore_ascii_case(".git") {
                saw_git = true;
                continue;
            }
            if matches!(
                name,
                "target"
                    | "node_modules"
                    | "dist"
                    | ".next"
                    | ".turbo"
                    | "__pycache__"
                    | ".venv"
                    | "venv"
                    | ".velum-trash"
                    | ".idea"
                    | ".cache"
            ) {
                return true;
            }
        }
    }
    saw_git
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::should_ignore_event_path;

    #[test]
    fn filters_build_caches_and_git_internals_while_allowing_source_and_head() {
        assert!(!should_ignore_event_path(Path::new(
            "C:/repo/app/src/main.rs"
        )));
        assert!(!should_ignore_event_path(Path::new("C:/repo/.git/HEAD")));
        assert!(!should_ignore_event_path(Path::new("C:/repo/.git/index")));
        assert!(should_ignore_event_path(Path::new(
            "C:/repo/.git/objects/ab/1234"
        )));
        assert!(should_ignore_event_path(Path::new(
            "C:/repo/app/target/debug/velum.exe"
        )));
        assert!(should_ignore_event_path(Path::new(
            "C:/repo/node_modules/pkg/index.js"
        )));
        assert!(should_ignore_event_path(Path::new(
            "C:/repo/.velum-trash/old.rs"
        )));
    }
}
