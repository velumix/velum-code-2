//! Small atomic JSON snapshots. The temporary file lives beside its destination.
use std::{fs, io::Write, path::Path};
pub fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    write_bytes(path, &bytes)
}
pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    // Check encoded bytes, including JSON escapes, before replacing a good
    // checkpoint. Readers reject snapshots larger than this limit.
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(
            "Saved data exceeds the 4 MB recovery limit. Shorten or close a large draft.".into(),
        );
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::File::create(&temporary).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        replace_snapshot(&temporary, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn replace_snapshot(temporary: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    for attempt in 0..6 {
        match fs::rename(temporary, destination) {
            Ok(()) => return Ok(()),
            Err(error) => {
                // Windows readers/sync clients can briefly omit delete sharing.
                // Retry the atomic rename only; never remove the saved file or
                // change permissions. Permanent denials still return an error.
                if attempt == 5 || !matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
                    return Err(error);
                }
                std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
            }
        }
    }
    fs::rename(temporary, destination)
}
