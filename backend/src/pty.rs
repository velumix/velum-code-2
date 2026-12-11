use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const READ_CHUNK: usize = 8192;
const EXIT_POLL_ATTEMPTS: u32 = 20;
const EXIT_POLL_INTERVAL_MS: u64 = 50;
type PtyChild = Arc<Mutex<Option<Box<dyn Child + Send + Sync>>>>;

pub struct RemoteTerminalBuffer {
    parser: vt100::Parser,
    chunks: VecDeque<(u64, String)>,
    chunk_bytes: usize,
    seq: u64,
    cols: u16,
    rows: u16,
    mode: String,
    running: bool,
    exit_code: Option<u32>,
}

pub struct RemoteTerminal {
    master: Box<dyn MasterPty + Send>,
    writer: Mutex<Box<dyn std::io::Write + Send>>,
    child: PtyChild,
    buffer: Arc<Mutex<RemoteTerminalBuffer>>,
}

#[derive(serde::Serialize, Clone)]
pub struct RemoteTerminalSnapshot {
    pub open: bool,
    pub running: bool,
    pub mode: String,
    pub cols: u16,
    pub rows: u16,
    pub seq: u64,
    pub screen: String,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub chunks: Vec<(u64, String)>,
    pub exit_code: Option<u32>,
}

#[derive(Default)]
pub struct PtyState {
    remote_sessions: Mutex<HashMap<String, RemoteTerminal>>,
}

impl PtyState {
    pub fn shutdown(&self) {
        if let Ok(mut remote) = self.remote_sessions.lock() {
            for (_, session) in remote.drain() {
                stop_child(&session.child);
            }
        }
    }

    pub fn remote_close(&self, id: &str) {
        let removed = self
            .remote_sessions
            .lock()
            .ok()
            .and_then(|mut map| map.remove(id));
        if let Some(session) = removed {
            stop_child(&session.child);
        }
    }

    pub fn remote_open(
        &self,
        id: &str,
        workspace: &Path,
        provider: Option<crate::providers::Provider>,
        mode: &str,
        cols: u16,
        rows: u16,
    ) -> Result<RemoteTerminalSnapshot, String> {
        self.remote_close(id);
        let cols = cols.clamp(40, 200);
        let rows = rows.clamp(12, 60);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Failed to open remote terminal: {e}"))?;

        let (mut cmd, resolved_mode) = if mode == "provider" {
            let prov = provider.unwrap_or_default();
            let bin = prov.resolve().ok_or_else(|| prov.missing())?;
            (build_command(&bin), format!("{prov:?}").to_lowercase())
        } else {
            #[cfg(windows)]
            let cmd = {
                let mut c = CommandBuilder::new("powershell.exe");
                c.arg("-NoLogo");
                c
            };
            #[cfg(not(windows))]
            let cmd = {
                let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
                CommandBuilder::new(shell)
            };
            (cmd, "shell".to_string())
        };
        if workspace.is_dir() {
            cmd.cwd(workspace);
        } else {
            cmd.cwd(home_dir());
        }

        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("Failed to attach terminal input: {e}"))?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("Failed to attach terminal output: {e}"))?;
        let child_proc = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Failed to launch terminal: {e}"))?;
        let child: PtyChild = Arc::new(Mutex::new(Some(child_proc)));
        let buffer = Arc::new(Mutex::new(RemoteTerminalBuffer {
            parser: vt100::Parser::new(rows, cols, 400),
            chunks: VecDeque::new(),
            chunk_bytes: 0,
            seq: 0,
            cols,
            rows,
            mode: resolved_mode,
            running: true,
            exit_code: None,
        }));

        {
            let mut map = self
                .remote_sessions
                .lock()
                .map_err(|_| "Remote terminal state unavailable.".to_string())?;
            map.insert(
                id.to_owned(),
                RemoteTerminal {
                    master: pair.master,
                    writer: Mutex::new(writer),
                    child: Arc::clone(&child),
                    buffer: Arc::clone(&buffer),
                },
            );
        }

        let buf_ref = Arc::clone(&buffer);
        let child_ref = Arc::clone(&child);
        std::thread::spawn(move || {
            let mut raw = [0u8; READ_CHUNK];
            let mut pending: Vec<u8> = Vec::new();
            const MAX_CHUNK_BYTES: usize = 128 * 1024;
            loop {
                match reader.read(&mut raw) {
                    Ok(0) => break,
                    Ok(n) => {
                        let slice = &raw[..n];
                        pending.extend_from_slice(slice);
                        let text = drain_valid_utf8(&mut pending);
                        if let Ok(mut b) = buf_ref.lock() {
                            b.parser.process(slice);
                            if !text.is_empty() {
                                b.seq += 1;
                                let seq = b.seq;
                                b.chunk_bytes += text.len();
                                b.chunks.push_back((seq, text));
                                while b.chunk_bytes > MAX_CHUNK_BYTES {
                                    if let Some((_, dropped)) = b.chunks.pop_front() {
                                        b.chunk_bytes = b.chunk_bytes.saturating_sub(dropped.len());
                                    } else {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let mut code: Option<u32> = None;
            for _ in 0..EXIT_POLL_ATTEMPTS {
                let found = child_ref
                    .lock()
                    .ok()
                    .and_then(|mut c| c.as_mut().and_then(|p| p.try_wait().ok().flatten()));
                if let Some(status) = found {
                    code = Some(status.exit_code());
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(EXIT_POLL_INTERVAL_MS));
            }
            if let Ok(mut b) = buf_ref.lock() {
                b.running = false;
                b.exit_code = code;
            }
        });

        Ok(self.remote_snapshot(id, 0))
    }

    pub fn remote_snapshot(&self, id: &str, after: u64) -> RemoteTerminalSnapshot {
        let Some(buffer) = self
            .remote_sessions
            .lock()
            .ok()
            .and_then(|map| map.get(id).map(|s| Arc::clone(&s.buffer)))
        else {
            return RemoteTerminalSnapshot {
                open: false,
                running: false,
                mode: String::new(),
                cols: 80,
                rows: 24,
                seq: 0,
                screen: String::new(),
                cursor_row: 0,
                cursor_col: 0,
                chunks: Vec::new(),
                exit_code: None,
            };
        };
        let b = buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let screen_ref = b.parser.screen();
        let (cursor_row, cursor_col) = screen_ref.cursor_position();
        let chunks = b
            .chunks
            .iter()
            .filter(|(seq, _)| *seq > after)
            .cloned()
            .collect();
        RemoteTerminalSnapshot {
            open: true,
            running: b.running,
            mode: b.mode.clone(),
            cols: b.cols,
            rows: b.rows,
            seq: b.seq,
            screen: screen_ref.contents(),
            cursor_row,
            cursor_col,
            chunks,
            exit_code: b.exit_code,
        }
    }

    pub fn remote_write(&self, id: &str, data: &str) -> Result<(), String> {
        if data.len() > 16_384 {
            return Err("Terminal input too large.".into());
        }
        let map = self
            .remote_sessions
            .lock()
            .map_err(|_| "Remote terminal state unavailable.".to_string())?;
        let session = map
            .get(id)
            .ok_or_else(|| "Terminal is not open. Start a terminal first.".to_string())?;
        let mut writer = session
            .writer
            .lock()
            .map_err(|_| "Terminal input unavailable.".to_string())?;
        use std::io::Write;
        writer
            .write_all(data.as_bytes())
            .and_then(|_| writer.flush())
            .map_err(|e| format!("Failed to write to terminal: {e}"))
    }

    pub fn remote_resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let cols = cols.clamp(40, 200);
        let rows = rows.clamp(12, 60);
        let map = self
            .remote_sessions
            .lock()
            .map_err(|_| "Remote terminal state unavailable.".to_string())?;
        let session = map
            .get(id)
            .ok_or_else(|| "Terminal is not open.".to_string())?;
        session
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Failed to resize terminal: {e}"))?;
        if let Ok(mut b) = session.buffer.lock() {
            b.cols = cols;
            b.rows = rows;
            b.parser.screen_mut().set_size(rows, cols);
        }
        Ok(())
    }
}

fn stop_child(handle: &PtyChild) {
    let child = handle.lock().ok().and_then(|mut child| child.take());
    if let Some(mut child) = child {
        if child.try_wait().ok().flatten().is_none() {
            #[cfg(windows)]
            if let Some(pid) = child.process_id() {
                crate::runner::terminate_tree(pid);
            }
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

/// Build the spawn command for the resolved binary. Script shims
/// (`.cmd`/`.bat`/`.ps1`) cannot be launched directly through ConPTY,
/// so they are wrapped in their interpreter.
pub(crate) fn build_command(muse_path: &Path) -> CommandBuilder {
    build_command_with_args(muse_path, &[])
}

pub(crate) fn build_command_with_args(muse_path: &Path, args: &[String]) -> CommandBuilder {
    let ext = muse_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("ps1") => {
            let mut cmd = CommandBuilder::new("powershell");
            cmd.arg("-NoProfile");
            cmd.arg("-ExecutionPolicy");
            cmd.arg("Bypass");
            cmd.arg("-File");
            cmd.arg(muse_path);
            cmd.args(args);
            cmd
        }
        Some("cmd" | "bat") => {
            // ConPTY's builder does not apply Rust's special batch-file
            // quoting. Pass the path as data so spaces, &, and % cannot
            // become shell syntax or environment-variable expansions.
            let mut cmd = CommandBuilder::new("powershell");
            cmd.args([
                "-NoLogo",
                "-NoProfile",
                "-Command",
                "$cliArgs = @(ConvertFrom-Json -InputObject $env:VELUM_CLI_ARGS); & $env:VELUM_CODE_CLI @cliArgs; exit $LASTEXITCODE",
            ]);
            cmd.env("VELUM_CODE_CLI", muse_path);
            cmd.env(
                "VELUM_CLI_ARGS",
                serde_json::to_string(args).unwrap_or_else(|_| "[]".into()),
            );
            cmd
        }
        _ => {
            let mut cmd = CommandBuilder::new(muse_path);
            cmd.args(args);
            cmd
        }
    }
}

/// Resolve a user shell by preference. `auto` prefers PowerShell 7, then
/// Windows PowerShell, then cmd. Returns (program, args, label). Interactive
/// shells keep the user's profile: a real shell should feel like theirs.
pub(crate) fn resolve_shell(shell: &str) -> (String, Vec<String>, String) {
    let on_path = |name: &str| -> Option<String> {
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .unwrap_or_default()
            .iter()
            .map(|d| d.join(name))
            .find(|p| p.is_file())
            .map(|p| p.display().to_string())
    };
    let pwsh = || on_path("pwsh.exe").or_else(|| on_path("pwsh"));
    let powershell = || on_path("powershell.exe").unwrap_or_else(|| "powershell.exe".into());
    match shell {
        "pwsh" => match pwsh() {
            Some(p) => (p, vec!["-NoLogo".into()], "PowerShell 7".into()),
            None => {
                let p = powershell();
                (
                    p,
                    vec!["-NoLogo".into()],
                    "Windows PowerShell (pwsh not found)".into(),
                )
            }
        },
        "cmd" => (
            on_path("cmd.exe").unwrap_or_else(|| "cmd.exe".into()),
            vec![],
            "Command Prompt".into(),
        ),
        "powershell" => {
            let p = powershell();
            (p, vec!["-NoLogo".into()], "Windows PowerShell".into())
        }
        _ => {
            if let Some(p) = pwsh() {
                (p, vec!["-NoLogo".into()], "PowerShell 7".into())
            } else {
                let p = powershell();
                (p, vec!["-NoLogo".into()], "Windows PowerShell".into())
            }
        }
    }
}

/// Editor-style token colors for PSReadLine, in the spirit of Zed's One Dark:
/// commands blue, keywords magenta, strings green, types yellow, variables
/// red. Colors are ANSI indices, so the terminal theme decides the actual
/// hue and light/dark both read well. Runs after the user's profile, in its
/// own scope; keys an older PSReadLine lacks are skipped individually. Uses
/// no double quotes so it survives Windows command-line quoting intact.
const SHELL_SYNTAX_COLORS: &str = "& { try { Import-Module PSReadLine -ErrorAction Stop; $e = [char]27; \
$c = [ordered]@{ Default = '39'; Command = '34'; Keyword = '35'; String = '32'; Type = '33'; \
Number = '93'; Variable = '31'; Member = '91'; Parameter = '96'; Operator = '36'; \
Comment = '3;90'; Error = '91'; ContinuationPrompt = '90'; Emphasis = '1;93'; \
Selection = '7'; InlinePrediction = '3;90'; ListPrediction = '33' }; \
foreach ($k in $c.Keys) { try { Set-PSReadLineOption -Colors @{ $k = $e + '[' + $c[$k] + 'm' } -ErrorAction Stop } catch {} } } catch {} }";

/// Interactive arguments for a resolved shell. PowerShell gets editor-style
/// syntax colors unless the user turned them off; cmd has no highlighter.
pub(crate) fn shell_args(base: Vec<String>, program: &str, syntax_colors: bool) -> Vec<String> {
    let name = Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut args = base;
    if syntax_colors && (name == "pwsh" || name == "powershell") {
        args.extend([
            "-NoExit".into(),
            "-Command".into(),
            SHELL_SYNTAX_COLORS.into(),
        ]);
    }
    args
}

pub(crate) fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// Split `buf` into the longest valid UTF-8 prefix plus the number of bytes
/// consumed. A trailing incomplete sequence is left unconsumed so the caller
/// can carry it into the next read; genuinely invalid bytes become U+FFFD.
/// This keeps multi-byte TUI output (box drawing, spinners) intact even when
/// a codepoint straddles two reads.
fn split_valid_utf8(buf: &[u8]) -> (String, usize) {
    match std::str::from_utf8(buf) {
        Ok(s) => (s.to_owned(), buf.len()),
        Err(e) => {
            let up_to = e.valid_up_to();
            let mut out = std::str::from_utf8(&buf[..up_to]).unwrap_or("").to_owned();
            let mut consumed = up_to;
            if let Some(len) = e.error_len() {
                out.push('\u{FFFD}');
                consumed += len;
            }
            (out, consumed)
        }
    }
}

fn drain_valid_utf8(pending: &mut Vec<u8>) -> String {
    let mut output = String::new();
    let mut total = 0;
    loop {
        let (text, consumed) = split_valid_utf8(&pending[total..]);
        if consumed == 0 {
            break;
        }
        output.push_str(&text);
        total += consumed;
    }
    pending.drain(..total);
    output
}

#[cfg(test)]
mod tests {
    use super::{drain_valid_utf8, resolve_shell, shell_args, split_valid_utf8};

    #[test]
    fn powershell_gets_syntax_colors_only_when_enabled() {
        let base = vec!["-NoLogo".to_string()];
        for program in [r"C:\Program Files\PowerShell\7\pwsh.exe", "powershell.exe"] {
            let args = shell_args(base.clone(), program, true);
            assert_eq!(&args[..3], ["-NoLogo", "-NoExit", "-Command"], "{program}");
            assert!(args[3].contains("Set-PSReadLineOption"));
            assert!(!args[3].contains('"'), "must survive command-line quoting");
            assert_eq!(shell_args(base.clone(), program, false), base);
        }
        assert!(shell_args(vec![], "cmd.exe", true).is_empty());
    }

    #[test]
    fn shell_resolution_prefers_requested_shell_and_loads_profile() {
        let (program, args, label) = resolve_shell("cmd");
        assert!(program.to_lowercase().ends_with("cmd.exe"), "{program}");
        assert!(args.is_empty());
        assert_eq!(label, "Command Prompt");
        for choice in ["auto", "pwsh", "powershell"] {
            let (program, args, label) = resolve_shell(choice);
            assert!(!program.is_empty());
            // Interactive user shells keep their profile (no -NoProfile) and
            // get no Velum-injected command string.
            assert_eq!(args, vec!["-NoLogo".to_string()], "{choice}");
            assert!(!label.is_empty());
        }
    }

    #[test]
    fn invalid_bytes_do_not_delay_valid_tail_until_another_read() {
        let mut pending = b"a\xffb\xfec".to_vec();
        assert_eq!(drain_valid_utf8(&mut pending), "a\u{fffd}b\u{fffd}c");
        assert!(pending.is_empty());
    }

    #[test]
    fn drain_keeps_only_incomplete_utf8_for_the_next_read() {
        let mut pending = vec![b'a', 0xff, 0xe2, 0x94];
        assert_eq!(drain_valid_utf8(&mut pending), "a\u{fffd}");
        assert_eq!(pending, vec![0xe2, 0x94]);
        pending.extend_from_slice(&[0x80, b'b']);
        assert_eq!(drain_valid_utf8(&mut pending), "─b");
        assert!(pending.is_empty());
    }

    #[test]
    fn valid_ascii_consumes_everything() {
        let (text, consumed) = split_valid_utf8(b"hello");
        assert_eq!(text, "hello");
        assert_eq!(consumed, 5);
    }

    #[test]
    fn split_multibyte_char_is_held_for_next_read() {
        let bytes = "─".as_bytes();
        assert_eq!(bytes.len(), 3);
        let (text, consumed) = split_valid_utf8(&bytes[..2]);
        assert_eq!(text, "");
        assert_eq!(consumed, 0);

        let mut carried: Vec<u8> = bytes[..2].to_vec();
        carried.extend_from_slice(&bytes[2..]);
        carried.extend_from_slice(b"ok");
        let (text, consumed) = split_valid_utf8(&carried);
        assert_eq!(text, "─ok");
        assert_eq!(consumed, carried.len());
    }

    #[test]
    fn invalid_byte_becomes_replacement_char() {
        let (text, consumed) = split_valid_utf8(b"a\xffb");
        assert_eq!(text, "a\u{FFFD}");
        assert_eq!(consumed, 2);
    }

    #[test]
    fn empty_input_is_empty_output() {
        let (text, consumed) = split_valid_utf8(b"");
        assert_eq!(text, "");
        assert_eq!(consumed, 0);
    }
}
