use super::*;

pub(super) fn user_home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .and_then(|p| p.canonicalize().ok())
        .filter(|p| p.is_dir())
}

pub(super) fn strip_verbatim(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    }
}

pub(super) fn path_key(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

pub(super) fn folder_name(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| strip_verbatim(path))
}

pub(super) fn clean_existing_dir(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return None;
    }
    let canon = std::path::PathBuf::from(trimmed).canonicalize().ok()?;
    canon.is_dir().then_some(canon)
}

pub(super) fn allowed_browse_roots(app: &crate::AppHandle) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = user_home_dir() {
        roots.push(home);
    }
    for s in app.state::<SessionLog>().summaries() {
        if let Some(canon) = clean_existing_dir(&s.workspace) {
            if !roots.iter().any(|r| canon.starts_with(r)) {
                // Only widen to the parent folder when it is not a filesystem root
                // (e.g. never widen `C:\proj` to `C:\` or `/tmp` to `/`).
                let candidate = canon
                    .parent()
                    .filter(|p| p.parent().is_some())
                    .map(std::path::Path::to_path_buf)
                    .unwrap_or(canon);
                if !roots.iter().any(|r| candidate.starts_with(r)) {
                    roots.push(candidate);
                }
            }
        }
    }
    roots
}

fn is_sensitive_segment(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".ssh" | ".aws" | ".gnupg" | ".kube" | "appdata"
    )
}

pub(super) fn path_within_roots(candidate: &std::path::Path, roots: &[std::path::PathBuf]) -> bool {
    roots.iter().any(|root| {
        if let Ok(rel) = candidate.strip_prefix(root) {
            !rel.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::Normal(s)
                        if s.to_str().is_some_and(is_sensitive_segment)
                )
            })
        } else {
            false
        }
    })
}
