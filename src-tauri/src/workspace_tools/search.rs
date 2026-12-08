use super::*;

// Drain both pipes even after the retained output is full, so a large tree
// cannot fill a pipe and deadlock Git. Never retain stderr/config contents.
pub(super) fn read_bounded(mut reader: impl Read, cap: usize) -> Result<(Vec<u8>, bool), String> {
    let mut bytes = Vec::with_capacity(cap);
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        let count = reader
            .read(&mut chunk)
            .map_err(|_| "Cannot read Git output.")?;
        if count == 0 {
            break;
        }
        let keep = count.min(cap.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&chunk[..keep]);
        truncated |= keep < count;
    }
    Ok((bytes, truncated))
}

/// Upper bound on line/entry reads per page so medium repos (including large
/// lockfiles) return real matches on page 1 instead of stalling empty after a
/// handful of files, while massive monorepos still paginate cleanly.
const MAX_PAGE_WORK: usize = 200_000;

/// A cursor retains directory iterators and an open file position, not a giant
/// list of results. Every page bounds work and output independently.
pub struct Search {
    root: PathBuf,
    query: String,
    needle: String,
    files_only: bool,
    case_sensitive: bool,
    generated: bool,
    directories: Vec<fs::ReadDir>,
    pending: VecDeque<PathBuf>,
    reader: Option<(PathBuf, BufReader<std::io::Take<fs::File>>, usize)>,
    pub skipped: usize,
    pub scanned: usize,
}
impl Search {
    pub fn new(
        root: &Path,
        path: &str,
        query: &str,
        mode: &str,
        case_sensitive: bool,
        generated: bool,
    ) -> Result<Self, String> {
        if query.len() > 500 {
            return Err("Search query exceeds 500 bytes.".into());
        }
        if mode != "text" && mode != "files" {
            return Err("Search mode must be text or files.".into());
        }
        if mode == "text" && query.is_empty() {
            return Err("Text search needs a nonempty literal query.".into());
        }
        if generated && (path.is_empty() || path == ".") {
            return Err(
                "To search generated files, choose a specific subdirectory or file.".into(),
            );
        }
        let start = resolve(root, path)?;
        let mut directories = vec![];
        let mut pending = VecDeque::new();
        if start.is_dir() {
            directories
                .push(fs::read_dir(start).map_err(|_| "Cannot list this directory.".to_string())?);
        } else {
            pending.push_back(start);
        }
        Ok(Self {
            root: root.into(),
            query: query.into(),
            needle: if case_sensitive {
                query.into()
            } else {
                query.to_lowercase()
            },
            files_only: mode == "files",
            case_sensitive,
            generated,
            directories,
            pending,
            reader: None,
            skipped: 0,
            scanned: 0,
        })
    }
    pub fn matches_request(&self, query: &str) -> bool {
        self.query == query
    }
    fn contains(&self, value: &str) -> bool {
        if self.case_sensitive {
            value.contains(&self.needle)
        } else {
            value.to_lowercase().contains(&self.needle)
        }
    }
    fn next_file(&mut self, work: &mut usize) -> Option<PathBuf> {
        while *work < MAX_PAGE_WORK {
            if let Some(path) = self.pending.pop_front() {
                return Some(path);
            }
            let entry = self.directories.last_mut()?.next();
            *work += 1;
            let Some(entry) = entry else {
                self.directories.pop();
                continue;
            };
            let Ok(entry) = entry else {
                self.skipped += 1;
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                self.skipped += 1;
                continue;
            };
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == ".git"
                || linked(&meta)
                || (!self.generated && meta.is_dir() && GENERATED.contains(&name.as_str()))
            {
                self.skipped += 1;
                continue;
            }
            if meta.is_dir() {
                match fs::read_dir(path) {
                    Ok(dir) => self.directories.push(dir),
                    Err(_) => self.skipped += 1,
                }
            } else if meta.is_file() {
                return Some(path);
            }
        }
        None
    }
    pub fn page(&mut self, limit: usize) -> Value {
        let mut matches = vec![];
        let mut work = 0;
        let mut bytes = 0;
        while matches.len() < limit.clamp(1, 50) && work < MAX_PAGE_WORK && bytes < 18000 {
            if self.reader.is_none() {
                let Some(file) = self.next_file(&mut work) else {
                    break;
                };
                let relative = file
                    .strip_prefix(&self.root)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .into_owned();
                let Ok(file) = resolve(&self.root, &relative) else {
                    self.skipped += 1;
                    continue;
                };
                self.scanned += 1;
                let relative = file
                    .strip_prefix(&self.root)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/");
                if self.files_only {
                    if self.contains(&relative) {
                        bytes += relative.len();
                        matches.push(json!({"path":relative}));
                    }
                    continue;
                }
                if fs::metadata(&file)
                    .map(|m| m.len() > MAX_SEARCH_FILE)
                    .unwrap_or(true)
                {
                    self.skipped += 1;
                    continue;
                }
                match fs::File::open(&file) {
                    Ok(open) => {
                        self.reader = Some((file, BufReader::new(open.take(MAX_SEARCH_FILE)), 0))
                    }
                    Err(_) => {
                        self.skipped += 1;
                        continue;
                    }
                }
            }
            work += 1;
            let Some((path, reader, number)) = self.reader.as_mut() else {
                break;
            };
            // File size bounds even a single enormous line. Invalid UTF-8 and
            // binary files are skipped explicitly, never lossy-searched.
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    self.reader = None;
                    continue;
                }
                Err(_) => {
                    self.skipped += 1;
                    self.reader = None;
                    continue;
                }
                _ => *number += 1,
            }
            if line.contains('\0') {
                self.skipped += 1;
                self.reader = None;
                continue;
            }
            let path = path
                .strip_prefix(&self.root)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .replace('\\', "/");
            let number = *number;
            if self.contains(&line) {
                let snippet: String = line
                    .trim_end_matches(['\r', '\n'])
                    .chars()
                    .take(1600)
                    .collect();
                bytes += snippet.len() + path.len();
                matches.push(json!({"path":path,"line":number,"text":snippet,"snippet_truncated":line.trim_end().chars().count()>1600}));
            }
        }
        let more =
            self.reader.is_some() || !self.pending.is_empty() || !self.directories.is_empty();
        json!({"matches":matches,"more":more,"scanned_files":self.scanned,"skipped_entries":self.skipped,
            "omissions":"Git metadata and links are excluded. Generated directories are excluded by default. Binary, unreadable and files over 2 MiB are skipped; counts are cumulative. No .gitignore filtering is applied.","excluded_generated_directories":GENERATED})
    }
}
