use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Isolated per-test filesystem sandbox containing a workspace directory,
/// an isolated `VELUM_CODE_CONFIG_DIR`, and an artifacts directory.
///
/// Automatically cleans up on drop unless `VELUM_TEST_KEEP=1` is set,
/// `keep_always()` was called, or the current thread is unwinding from a panic
/// (so failed runs preserve forensic state on disk).
pub struct TestEnv {
    name: String,
    root: PathBuf,
    workspace: PathBuf,
    config_dir: PathBuf,
    artifacts_dir: PathBuf,
    keep_always: bool,
    keep_on_panic: bool,
}

impl TestEnv {
    pub fn new(name: &str) -> Self {
        let slug = sanitize_slug(name);
        let id = &Uuid::new_v4().simple().to_string()[..8];
        let base = std::env::var_os("VELUM_TEST_SANDBOX_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("velum-test-sandbox"));
        let root = base.join(format!("{slug}-{id}"));
        let workspace = root.join("workspace");
        let config_dir = root.join("config");
        let artifacts_dir = root.join("artifacts");

        for dir in [&workspace, &config_dir, &artifacts_dir] {
            fs::create_dir_all(dir).unwrap_or_else(|e| {
                panic!("velum-testkit: failed creating {}: {e}", dir.display());
            });
        }

        let keep_always = std::env::var("VELUM_TEST_KEEP")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false);

        Self {
            name: name.to_owned(),
            root,
            workspace,
            config_dir,
            artifacts_dir,
            keep_always,
            keep_on_panic: true,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn artifacts_dir(&self) -> &Path {
        &self.artifacts_dir
    }

    pub fn keep_always(&mut self) -> &mut Self {
        self.keep_always = true;
        self
    }

    pub fn keep_on_panic(&mut self, keep: bool) -> &mut Self {
        self.keep_on_panic = keep;
        self
    }

    /// Environment variables required to run Velum binaries without touching
    /// user state or handing off to a running desktop instance.
    pub fn isolated_app_env(&self) -> Vec<(String, String)> {
        vec![
            ("VELUM_ISOLATED_TEST".into(), "1".into()),
            (
                "VELUM_CODE_CONFIG_DIR".into(),
                self.config_dir.to_string_lossy().into_owned(),
            ),
        ]
    }

    /// Writes a UTF-8 file relative to the sandbox workspace, creating parent
    /// directories automatically.
    pub fn write_file(&self, rel: impl AsRef<Path>, content: impl AsRef<str>) -> PathBuf {
        let path = self.workspace.join(rel.as_ref());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|e| {
                panic!(
                    "velum-testkit: failed creating parent {}: {e}",
                    parent.display()
                )
            });
        }
        fs::write(&path, content.as_ref())
            .unwrap_or_else(|e| panic!("velum-testkit: failed writing {}: {e}", path.display()));
        path
    }

    pub fn read_file(&self, rel: impl AsRef<Path>) -> String {
        let path = self.workspace.join(rel.as_ref());
        fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("velum-testkit: failed reading {}: {e}", path.display()))
    }

    pub fn exists(&self, rel: impl AsRef<Path>) -> bool {
        self.workspace.join(rel.as_ref()).exists()
    }

    /// Writes a diagnostic artifact inside `artifacts_dir()`.
    pub fn write_artifact(&self, rel: impl AsRef<Path>, content: impl AsRef<str>) -> PathBuf {
        let path = self.artifacts_dir.join(rel.as_ref());
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, content.as_ref());
        path
    }

    /// Initializes a clean git repository inside `workspace()` with an initial
    /// commit on branch `main` and deterministic local test identity.
    pub fn init_git(&self) -> GitRepo {
        let repo = GitRepo {
            dir: self.workspace.clone(),
        };
        repo.must_run(&["init", "-b", "main"]);
        repo.must_run(&["config", "user.name", "Velum Test"]);
        repo.must_run(&["config", "user.email", "test@velum.local"]);
        repo.must_run(&["config", "commit.gpgsign", "false"]);
        self.write_file("README.md", "# Velum Test Workspace\n");
        repo.commit_all("initial commit");
        repo
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let preserve = self.keep_always || (self.keep_on_panic && std::thread::panicking());
        if preserve {
            eprintln!(
                "[velum-testkit] preserving sandbox '{}' at {}",
                self.name,
                self.root.display()
            );
            return;
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Ergonomic git fixture bound to a [`TestEnv`] workspace.
#[derive(Clone, Debug)]
pub struct GitRepo {
    dir: PathBuf,
}

impl GitRepo {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn run(&self, args: &[&str]) -> Result<String, String> {
        let mut cmd = Command::new("git");
        cmd.args(["-c", "core.quotePath=false", "-C"])
            .arg(&self.dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("failed spawning git {:?}: {e}", args))?;
        if !out.status.success() {
            return Err(format!(
                "git {:?} exited {:?}: {}",
                args,
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn must_run(&self, args: &[&str]) -> String {
        self.run(args)
            .unwrap_or_else(|e| panic!("velum-testkit git error: {e}"))
    }

    pub fn commit_all(&self, message: &str) -> String {
        self.must_run(&["add", "-A"]);
        self.must_run(&["commit", "-m", message]);
        self.must_run(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    pub fn create_branch(&self, branch: &str) {
        self.must_run(&["checkout", "-b", branch]);
    }

    pub fn checkout(&self, branch: &str) {
        self.must_run(&["checkout", branch]);
    }

    pub fn is_clean(&self) -> bool {
        self.must_run(&["status", "--porcelain"]).trim().is_empty()
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "case".to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}
