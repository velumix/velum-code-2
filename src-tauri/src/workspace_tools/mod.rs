//! Host tools are confined to the selected project. Search is resumable and
//! reports every omission. Deletion requires a fresh content hash and is never
//! recursive. No tool can alter Git metadata.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
};

pub const GENERATED: &[&str] = &[
    "node_modules",
    ".preview",
    "target",
    "dist",
    "dist-ssr",
    ".qa",
    "build",
    ".gradle",
    "vendor",
    "coverage",
    "playwright-report",
    "test-results",
];
const MAX_HASH: u64 = 256 * 1024 * 1024;
const MAX_SEARCH_FILE: u64 = 2 * 1024 * 1024;

pub fn linked(meta: &fs::Metadata) -> bool {
    // On Windows Rust uses the reparse tag's name-surrogate bit, so this
    // includes junctions and symbolic links, without mistaking OneDrive Cloud
    // Files for path redirects. Canonical containment is checked separately.
    meta.file_type().is_symlink()
}

pub fn resolve(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(
            "Use a relative path inside the selected project; parent traversal is unavailable."
                .into(),
        );
    }
    let mut joined = root.to_path_buf();
    for component in path.components() {
        if let Component::Normal(name) = component {
            let name_text = name.to_string_lossy();
            if name_text.eq_ignore_ascii_case(".git")
                || name_text.contains(':')
                || name_text.ends_with(['.', ' '])
            {
                return Err(
                    "Git metadata, alternate streams and ambiguous Windows paths are unavailable."
                        .into(),
                );
            }
            joined.push(name);
            let metadata = fs::symlink_metadata(&joined)
                .map_err(|_| "Path is missing or unreadable.".to_string())?;
            if linked(&metadata) {
                return Err(
                    "Links and redirecting reparse points below the project root are unavailable."
                        .into(),
                );
            }
        }
    }
    let actual = fs::canonicalize(&joined).map_err(|_| "Path is unreadable.".to_string())?;
    if !actual.starts_with(root) {
        return Err("Path leaves the selected project.".into());
    }
    Ok(actual)
}

fn digest(path: &Path) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|_| "Cannot read this file.".to_string())?;
    let meta = file
        .metadata()
        .map_err(|_| "Cannot inspect this file.".to_string())?;
    if !meta.is_file() || meta.len() > MAX_HASH {
        return Err("Expected a regular file no larger than 256 MiB.".into());
    }
    let mut hasher = Sha256::new();
    let mut file = file.take(MAX_HASH + 1);
    let mut total = 0u64;
    let mut bytes = [0u8; 65536];
    loop {
        let size = file
            .read(&mut bytes)
            .map_err(|_| "Cannot hash this file.".to_string())?;
        if size == 0 {
            break;
        }
        total += size as u64;
        if total > MAX_HASH {
            return Err("File grew beyond the hash limit; inspect it again.".into());
        }
        hasher.update(&bytes[..size]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn inspect(root: &Path, relative: &str) -> Result<Value, String> {
    let path = resolve(root, relative)?;
    let hash = digest(&path)?;
    Ok(
        json!({"path":relative,"bytes":fs::metadata(path).map_err(|_|"Cannot inspect this file.")?.len(),"sha256":hash}),
    )
}

pub fn delete(root: &Path, relative: &str, expected: &str) -> Result<Value, String> {
    if expected.len() != 64 || !expected.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "Invalid expected_sha256: supply all 64 hexadecimal characters from inspect_file.sha256 unchanged; received {} characters. A hash prefix cannot authorize removal. No file was deleted.",
            expected.chars().count()
        ));
    }
    let path = resolve(root, relative)?;
    if digest(&path)? != expected.to_ascii_lowercase() {
        return Err("The file changed. Inspect it again before deleting.".into());
    }
    // Recheck the path immediately before removal. This is a regular-file
    // operation; remove_file never recursively follows a directory.
    if resolve(root, relative)? != path {
        return Err("The path changed. Inspect it again.".into());
    }
    fs::remove_file(path).map_err(|_| {
        "File removal failed; Windows or another process may hold it open.".to_string()
    })?;
    Ok(json!({"path":relative,"deleted":true,"sha256":expected,"recursive":false}))
}

pub fn repository_root(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|p| p.join(".git").is_dir() || p.join(".git").is_file())
        .map(Path::to_path_buf)
}

mod git;
mod search;
pub use git::*;
use search::read_bounded;
pub use search::*;
#[cfg(test)]
mod tests;
