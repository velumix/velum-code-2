//! Clickable `path:line:col` links in terminal output, Zed-style: only paths
//! that exist on disk are offered, and a click opens the file in the user's
//! editor at that position.
use std::path::{Path, PathBuf};
use tauri::AppHandle;

const MAX_CANDIDATES: usize = 64;
const MAX_PATH_CHARS: usize = 1024;

/// Resolve `raw` (as printed by a program) against `base`, the directory the
/// output was produced in. Returns the canonical path only if it exists.
pub(crate) fn resolve_path(base: Option<&Path>, raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_PATH_CHARS || raw.contains('\0') {
        return None;
    }
    let home = crate::pty::home_dir;
    let path = match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        Some(rest) => home().join(rest),
        None => {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                path
            } else {
                base.filter(|b| b.is_dir())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(home)
                    .join(path)
            }
        }
    };
    path.canonicalize().ok().map(strip_verbatim)
}

/// `canonicalize` yields `\\?\C:\...` on Windows; editors want `C:\...`.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

/// For each candidate, the absolute path it names, or `None` if nothing
/// exists there. Lets the terminal underline only real files.
#[tauri::command]
pub async fn terminal_resolve_paths(
    base: Option<String>,
    paths: Vec<String>,
) -> Vec<Option<String>> {
    let base = base.filter(|b| !b.trim().is_empty()).map(PathBuf::from);
    paths
        .iter()
        .take(MAX_CANDIDATES)
        .map(|raw| resolve_path(base.as_deref(), raw).map(|p| p.display().to_string()))
        .collect()
}

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    names
        .iter()
        .find_map(|name| dirs.iter().map(|d| d.join(name)).find(|p| p.is_file()))
}

/// Open a resolved terminal link (see [`open_location`]).
#[tauri::command]
pub async fn terminal_open_path(
    app: AppHandle,
    path: String,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<String, String> {
    open_location(&app, Path::new(&path), line, column)
}

/// Files go to Zed, then VS Code, then Cursor at `line:column`; with none
/// installed (or for folders) the system handler opens it. Returns the name
/// of what opened it.
pub(crate) fn open_location(
    app: &AppHandle,
    path: &Path,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<String, String> {
    if !path.is_absolute() {
        return Err("Only absolute paths can be opened.".into());
    }
    let path = path
        .canonicalize()
        .map(strip_verbatim)
        .map_err(|_| format!("{} no longer exists.", path.display()))?;
    if path.is_file() {
        let target = match (line.filter(|l| *l > 0), column.filter(|c| *c > 0)) {
            (Some(l), Some(c)) => format!("{}:{l}:{c}", path.display()),
            (Some(l), None) => format!("{}:{l}", path.display()),
            _ => path.display().to_string(),
        };
        let editors: [(&str, &[&str], &[&str]); 3] = [
            ("Zed", &["zed.exe", "Zed.exe", "zed"], &[]),
            ("VS Code", &["code.cmd", "code.exe", "code"], &["-g"]),
            ("Cursor", &["cursor.cmd", "cursor.exe", "cursor"], &["-g"]),
        ];
        for (label, names, flags) in editors {
            let Some(program) = on_path(names) else {
                continue;
            };
            let mut cmd = std::process::Command::new(program);
            cmd.args(flags).arg(&target);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
            }
            if cmd.spawn().is_ok() {
                return Ok(label.into());
            }
        }
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_path(path.display().to_string(), None::<&str>)
        .map_err(|e| e.to_string())?;
    Ok("system".into())
}

#[cfg(test)]
mod tests {
    use super::resolve_path;

    #[test]
    fn resolves_relative_and_absolute_paths_that_exist() {
        let dir = std::env::temp_dir().join(format!("velum-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join("main.rs"), "").unwrap();
        let rel = resolve_path(Some(&dir), "src/main.rs").expect("relative");
        assert!(rel.ends_with("main.rs"));
        assert!(!rel.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(
            resolve_path(None, &rel.display().to_string()),
            Some(rel.clone())
        );
        assert_eq!(resolve_path(Some(&dir), "src/missing.rs"), None);
        assert_eq!(resolve_path(Some(&dir), ""), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
