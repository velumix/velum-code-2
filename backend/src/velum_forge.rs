//! Built-in standalone Velum Forge 3D Engine & MCP bridge inside VelumCode 2.0.
//!
//! Discovers Velum Forge + Blender 5.2+/5.3+ + build123d CAD venv, runs the
//! 6-Gate 3D production pipeline (`new`, `generate`, `qa`, `bake`, `inspect`,
//! `review`, `run`, `doctor`) off-thread with `CREATE_NO_WINDOW`, discovers
//! local 3D assets (`asset_spec.json`, QA verdicts, renders, GLB/OBJ/BLEND),
//! and syncs Velum Forge's official 3D Engineering Skills directly into
//! VelumCode's local procedural Skills store.

use crate::app_handle::AppHandle;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeAssetInfo {
    pub name: String,
    pub dir: String,
    pub kind: String,
    pub detail_tier: String,
    pub build_script: Option<String>,
    pub bake_script: Option<String>,
    pub model_preview_path: Option<String>,
    pub qa_status: Option<String>,
    pub qa_score: Option<f64>,
    pub render_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeDoctorReport {
    pub forge_root: Option<String>,
    pub python_exe: Option<String>,
    pub vforge_cli: Option<String>,
    pub blender_exe: Option<String>,
    pub skills_bundled_count: usize,
    pub ready: bool,
    pub assets: Vec<ForgeAssetInfo>,
    pub notes: Vec<String>,
}

fn hidden_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Discovers the Velum Forge engine root (works standalone from env var,
/// `%LOCALAPPDATA%\VelumForge`, `~/OneDrive/Desktop/VelumForge`, `~/Desktop/VelumForge`,
/// or a `VelumForge` folder inside the active workspace).
pub fn find_forge_root(workspace: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for env_key in ["VELUM_FORGE_HOME", "VELUM_FORGE_DIR"] {
        if let Ok(env_root) = std::env::var(env_key) {
            if !env_root.trim().is_empty() {
                candidates.push(PathBuf::from(env_root));
            }
        }
    }
    if let Some(ws) = workspace {
        if ws.join("velum_forge").join("cli.py").is_file() {
            return Some(ws.to_path_buf());
        }
        candidates.push(ws.join("velum-forge"));
        candidates.push(ws.join("VelumForge"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("velum-forge"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local_path = PathBuf::from(local);
        candidates.push(local_path.join("Velum Code GPUI").join("velum-forge"));
        candidates.push(local_path.join("VelumForge"));
        candidates.push(
            local_path
                .join("Velum Code GPUI")
                .join("tools")
                .join("VelumForge"),
        );
    }
    if let Some(home) = user_home() {
        candidates.push(home.join("OneDrive").join("Desktop").join("VelumForge"));
        candidates.push(home.join("Desktop").join("VelumForge"));
        candidates.push(home.join("VelumForge"));
        candidates.push(home.join(".velum-forge").join("repo"));
    }
    candidates
        .into_iter()
        .find(|dir| dir.join("velum_forge").join("cli.py").is_file())
}

pub fn find_forge_python(forge_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = forge_root {
        for rel in [
            ".venv/Scripts/python.exe",
            ".venv/bin/python",
            "venv/Scripts/python.exe",
        ] {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(home) = user_home() {
        let cfg_path = home.join(".velum-forge").join("config.json");
        if let Ok(raw) = fs::read_to_string(cfg_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(p) = val["python_exe"].as_str().map(PathBuf::from) {
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

pub fn find_vforge_cli(forge_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = forge_root {
        for rel in [".venv/Scripts/vforge.exe", ".venv/bin/vforge"] {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for name in ["vforge.exe", "vforge.cmd", "vforge"] {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub fn find_blender_exe() -> Option<PathBuf> {
    // 1. Check ~/.velum-forge/config.json
    if let Some(home) = user_home() {
        let cfg_path = home.join(".velum-forge").join("config.json");
        if let Ok(raw) = fs::read_to_string(cfg_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(p) = val["blender_exe"].as_str().map(PathBuf::from) {
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    // 2. Check standard Blender Foundation installs (prefer newest version)
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let bf = PathBuf::from(pf).join("Blender Foundation");
        if let Ok(entries) = fs::read_dir(&bf) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            dirs.reverse();
            for d in dirs {
                let exe = d.join("blender.exe");
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    // 3. Check Steam default path
    if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
        let steam_blender = PathBuf::from(pf86)
            .join("Steam")
            .join("steamapps")
            .join("common")
            .join("Blender")
            .join("blender.exe");
        if steam_blender.is_file() {
            return Some(steam_blender);
        }
    }
    // 4. PATH
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for name in ["blender.exe", "blender"] {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn run_vforge_args(workspace: &Path, args: &[String]) -> Result<Value, String> {
    let forge_root = find_forge_root(Some(workspace));
    let mut cmd = if let Some(py) = find_forge_python(forge_root.as_deref()) {
        let mut c = hidden_command(&py);
        c.args(["-m", "velum_forge.cli"]);
        if let Some(root) = &forge_root {
            c.env("PYTHONPATH", root);
        }
        c
    } else if let Some(cli) = find_vforge_cli(forge_root.as_deref()) {
        hidden_command(&cli)
    } else {
        return Err(
            "Velum Forge runtime not found. Place VelumForge at Desktop/VelumForge (or set VELUM_FORGE_HOME) and run Setup-VelumForge.cmd once."
                .into(),
        );
    };

    cmd.args(args)
        .current_dir(workspace)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to invoke Velum Forge: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let code = output.status.code().unwrap_or(-1);
    let combined = if stderr.trim().is_empty() {
        stdout.clone()
    } else if stdout.trim().is_empty() {
        stderr.clone()
    } else {
        format!("{stdout}\n{stderr}")
    };

    if !output.status.success() {
        let tail: String = combined
            .chars()
            .rev()
            .take(2400)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return Err(format!("vforge exited with code {code}:\n{tail}"));
    }

    let trimmed: String = combined.chars().take(12_000).collect();
    Ok(json!({
        "ok": true,
        "exit_code": code,
        "output": trimmed,
    }))
}

pub fn discover_assets(workspace: &Path) -> Vec<ForgeAssetInfo> {
    let mut scan_roots = vec![
        workspace.to_path_buf(),
        workspace.join("assets"),
        workspace.join("examples"),
    ];
    if let Some(forge) = find_forge_root(Some(workspace)) {
        scan_roots.push(forge.join("examples"));
        scan_roots.push(forge.join("assets"));
    }

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for root in scan_roots {
        if !root.is_dir() {
            continue;
        }
        // Check root itself and immediate child directories
        let mut dirs = vec![root.clone()];
        if let Ok(entries) = fs::read_dir(&root) {
            for ent in entries.flatten().take(60) {
                if ent.path().is_dir() {
                    dirs.push(ent.path());
                }
            }
        }
        for dir in dirs {
            let spec_path = dir.join("asset_spec.json");
            let build_script = find_matching_script(&dir, "build_", ".py");
            if !spec_path.is_file() && build_script.is_none() {
                continue;
            }
            let canon = dir.canonicalize().unwrap_or(dir.clone());
            let key = canon.to_string_lossy().to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            let spec: Value = fs::read_to_string(&spec_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Value::Null);
            let name = spec["name"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| {
                    canon
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "asset".into());
            let kind = spec["kind"].as_str().unwrap_or("prop").to_string();
            let detail_tier = spec["detail_tier"]
                .as_str()
                .unwrap_or("standard")
                .to_string();
            let bake_script = find_matching_script(&canon, "bake", ".py");
            let model_preview_path = find_preview_mesh(&canon);

            let (qa_status, qa_score) = fs::read_to_string(canon.join("qa_report.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .map(|v| {
                    let st = v["status"]
                        .as_str()
                        .or_else(|| v["verdict"].as_str())
                        .map(str::to_owned);
                    let sc = v["score"].as_f64();
                    (st, sc)
                })
                .unwrap_or((None, None));
            let render_count = fs::read_dir(canon.join("renders"))
                .ok()
                .map(|rd| rd.flatten().count())
                .unwrap_or(0);

            out.push(ForgeAssetInfo {
                name,
                dir: canon.display().to_string(),
                kind,
                detail_tier,
                build_script: build_script.map(|p| p.display().to_string()),
                bake_script: bake_script.map(|p| p.display().to_string()),
                model_preview_path: model_preview_path.map(|p| p.display().to_string()),
                qa_status,
                qa_score,
                render_count,
            });
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    out
}

fn find_matching_script(dir: &Path, prefix: &str, suffix: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.starts_with(prefix) && name.ends_with(suffix) {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn find_preview_mesh(dir: &Path) -> Option<PathBuf> {
    for sub in [dir.to_path_buf(), dir.join("export"), dir.join("exports")] {
        if let Ok(entries) = fs::read_dir(&sub) {
            for ent in entries.flatten() {
                let p = ent.path();
                if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                    if matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "obj" | "glb" | "gltf" | "fbx"
                    ) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

pub fn doctor(workspace: &Path) -> ForgeDoctorReport {
    let forge_root = find_forge_root(Some(workspace));
    let python_exe = find_forge_python(forge_root.as_deref());
    let vforge_cli = find_vforge_cli(forge_root.as_deref());
    let blender_exe = find_blender_exe();
    let skills_bundled_count = forge_root
        .as_ref()
        .and_then(|r| fs::read_dir(r.join("plugins/velum-forge/skills")).ok())
        .map(|rd| rd.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0);
    let assets = discover_assets(workspace);

    let mut notes = Vec::new();
    if forge_root.is_none() {
        notes.push("VelumForge repository not detected yet (checked VELUM_FORGE_HOME, Desktop/VelumForge, %LOCALAPPDATA%/VelumForge).".into());
    }
    if blender_exe.is_none() {
        notes.push("Blender 5.2+/5.3+ not detected — install Blender or set blender_exe in ~/.velum-forge/config.json.".into());
    }
    if python_exe.is_none() && vforge_cli.is_none() {
        notes.push("Velum Forge Python .venv not found — run Setup-VelumForge.cmd once to install build123d & trimesh.".into());
    }

    let ready = (python_exe.is_some() || vforge_cli.is_some()) && blender_exe.is_some();
    ForgeDoctorReport {
        forge_root: forge_root.map(|p| p.display().to_string()),
        python_exe: python_exe.map(|p| p.display().to_string()),
        vforge_cli: vforge_cli.map(|p| p.display().to_string()),
        blender_exe: blender_exe.map(|p| p.display().to_string()),
        skills_bundled_count,
        ready,
        assets,
        notes,
    }
}

/// Syncs Velum Forge's official 3D Engineering Skills directly into VelumCode 2.0's
/// local Skills store so every AI provider inside VelumCode knows the 6-Gate 3D pipeline.
pub fn sync_forge_skills(app: &AppHandle, workspace: &Path) -> Result<Value, String> {
    let forge_root = find_forge_root(Some(workspace))
        .ok_or_else(|| "VelumForge folder not found to sync skills from.".to_string())?;
    let skills_dir = forge_root
        .join("plugins")
        .join("velum-forge")
        .join("skills");
    if !skills_dir.is_dir() {
        return Err(format!(
            "No skills directory found at {}",
            skills_dir.display()
        ));
    }
    let state = app.state::<crate::skills::SkillState>();
    let mut synced = Vec::new();
    for ent in fs::read_dir(&skills_dir)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let dir = ent.path();
        if !dir.is_dir() {
            continue;
        }
        let skill_md = dir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let Some(slug) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let content = fs::read_to_string(&skill_md).map_err(|e| e.to_string())?;
        let draft = crate::skills::LocalDraft {
            id: Some(format!("local.{slug}")),
            name: slug.replace('-', " "),
            description: format!("Velum Forge 3D engineering skill ({slug})."),
            tags: vec![
                "velum-forge".into(),
                "3d".into(),
                "blender".into(),
                "cad".into(),
            ],
            body: content,
        };
        if state.save_local(draft).is_ok() {
            synced.push(slug.to_string());
        }
    }
    Ok(json!({
        "ok": true,
        "synced": synced,
        "count": synced.len(),
        "message": format!("Synced {} Velum Forge 3D skills into VelumCode.", synced.len()),
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn new_asset(
    workspace: &Path,
    kind: &str,
    name: &str,
    detail_tier: &str,
    botanics: bool,
    roads: bool,
    lods: bool,
    variants: bool,
) -> Result<Value, String> {
    new_asset_with_subcategory(
        workspace,
        kind,
        name,
        "",
        detail_tier,
        botanics,
        roads,
        lods,
        variants,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn new_asset_with_subcategory(
    workspace: &Path,
    kind: &str,
    name: &str,
    subcategory: &str,
    detail_tier: &str,
    botanics: bool,
    roads: bool,
    lods: bool,
    variants: bool,
) -> Result<Value, String> {
    let mut args = vec![
        "new".into(),
        if kind.trim().is_empty() {
            "prop"
        } else {
            kind.trim()
        }
        .into(),
        name.trim().to_string(),
        "--detail-tier".into(),
        if detail_tier.trim().is_empty() {
            "standard"
        } else {
            detail_tier.trim()
        }
        .into(),
    ];
    if !subcategory.trim().is_empty() {
        args.extend(["--subcategory".into(), subcategory.trim().into()]);
    }
    if botanics {
        args.push("--botanics".into());
    }
    if roads {
        args.push("--roads".into());
    }
    if lods {
        args.push("--lods".into());
    }
    if variants {
        args.push("--variants".into());
    }
    run_vforge_args(workspace, &args)
}

pub fn generate_asset(workspace: &Path, params: &Value) -> Result<Value, String> {
    let name = params["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Provide `name` for the 3D asset.")?;
    let mut args = vec!["generate".into(), name.into()];
    if let Some(kind) = params["kind"].as_str().filter(|s| !s.trim().is_empty()) {
        args.extend(["--kind".into(), kind.into()]);
    }
    if let Some(sub) = params["subcategory"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        args.extend(["--subcategory".into(), sub.into()]);
    }
    if let Some(tier) = params["detail_tier"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        args.extend(["--detail-tier".into(), tier.into()]);
    }
    if let Some(len) = params["length"].as_f64() {
        args.extend(["--length".into(), len.to_string()]);
    }
    if let Some(prompt) = params["prompt"].as_str().filter(|s| !s.trim().is_empty()) {
        args.extend(["--prompt".into(), prompt.into()]);
    }
    if params["high_poly"].as_bool().unwrap_or(false) {
        args.push("--high-poly".into());
    }
    if params["botanics"].as_bool().unwrap_or(false) {
        args.push("--botanics".into());
    }
    if params["roads"].as_bool().unwrap_or(false) {
        args.push("--roads".into());
    }
    if params["lods"].as_bool().unwrap_or(false) {
        args.push("--lods".into());
    }
    if params["variants"].as_bool().unwrap_or(false) {
        args.push("--variants".into());
    }
    if let Some(refs) = params["refs"].as_array() {
        for r in refs {
            if let Some(path) = r.as_str().filter(|s| !s.trim().is_empty()) {
                args.extend(["--ref".into(), path.into()]);
            }
        }
    }
    run_vforge_args(workspace, &args)
}

pub fn run_qa(
    workspace: &Path,
    asset_script: &str,
    profile: &str,
    detail_tier: &str,
    fast: bool,
    high_poly: bool,
) -> Result<Value, String> {
    if asset_script.trim().is_empty() {
        return Err(
            "Provide `asset_script` path (e.g. examples/my_asset/build_my_asset.py).".into(),
        );
    }
    let mut args = vec!["qa".into(), asset_script.trim().into()];
    if !profile.trim().is_empty() {
        args.extend(["--profile".into(), profile.trim().into()]);
    }
    if !detail_tier.trim().is_empty() {
        args.extend(["--detail-tier".into(), detail_tier.trim().into()]);
    }
    if fast {
        args.push("--fast".into());
    }
    if high_poly {
        args.push("--high-poly".into());
    }
    run_vforge_args(workspace, &args)
}

pub fn run_bake(
    workspace: &Path,
    bake_script: &str,
    variants: bool,
    lods: bool,
    device: &str,
) -> Result<Value, String> {
    if bake_script.trim().is_empty() {
        return Err("Provide `bake_script` path (e.g. bake_lod_variants.py).".into());
    }
    let mut args = vec!["bake".into(), bake_script.trim().into()];
    if variants {
        args.push("--variants".into());
    }
    if lods {
        args.push("--lods".into());
    }
    if !device.trim().is_empty() {
        args.extend(["--device".into(), device.trim().into()]);
    }
    run_vforge_args(workspace, &args)
}

pub fn inspect_mesh(workspace: &Path, mesh_path: &str) -> Result<Value, String> {
    if mesh_path.trim().is_empty() {
        return Err("Provide `mesh_path` (.glb/.fbx/.obj/.blend).".into());
    }
    run_vforge_args(workspace, &["inspect".into(), mesh_path.trim().into()])
}

pub fn run_review(
    workspace: &Path,
    subcommand: &str,
    asset_dir: &str,
    extra_args: &[String],
) -> Result<Value, String> {
    if asset_dir.trim().is_empty() {
        return Err("Provide `asset_dir`.".into());
    }
    let sub = if subcommand.trim().is_empty() {
        "status"
    } else {
        subcommand.trim()
    };
    let mut args = vec!["review".into(), sub.into(), asset_dir.trim().into()];
    args.extend(extra_args.iter().cloned());
    run_vforge_args(workspace, &args)
}

pub fn run_blender_script(workspace: &Path, script_path: &str) -> Result<Value, String> {
    if script_path.trim().is_empty() {
        return Err("Provide `script_path` (.py Blender script).".into());
    }
    run_vforge_args(workspace, &["run".into(), script_path.trim().into()])
}

pub fn retexture_blend(
    workspace: &Path,
    source_blend: &str,
    object_name: &str,
    subcategory: &str,
    in_place: bool,
) -> Result<Value, String> {
    if source_blend.trim().is_empty() {
        return Err("Provide `source_blend` (.blend path) for in-place retexturing.".into());
    }
    let mut args = vec!["retexture".into(), source_blend.trim().into()];
    if !object_name.trim().is_empty() {
        args.extend(["--object".into(), object_name.trim().into()]);
    }
    if !subcategory.trim().is_empty() {
        args.extend(["--subcategory".into(), subcategory.trim().into()]);
    }
    if in_place {
        args.push("--in-place".into());
    }
    run_vforge_args(workspace, &args)
}

fn build_analyze_ref_args(
    asset_dir: &str,
    kind: &str,
    nanobanana: bool,
    turnaround: bool,
) -> Vec<String> {
    let mut args = vec!["analyze-ref".into(), asset_dir.trim().into()];
    if !kind.trim().is_empty() {
        args.extend(["--kind".into(), kind.trim().into()]);
    }
    if nanobanana {
        args.push("--nanobanana".into());
    }
    if turnaround {
        args.push("--turnaround".into());
    }
    args
}

/// Runs Velum Forge v2.2 Stage 0 Reference Analyzer (`vforge analyze-ref`):
/// synthesizes Depth/Normal relief sheets, per-part feature cards, and
/// cross-reference variant/rail-offset reconciliation.
pub fn analyze_ref(
    workspace: &Path,
    asset_dir: &str,
    kind: &str,
    nanobanana: bool,
    turnaround: bool,
) -> Result<Value, String> {
    if asset_dir.trim().is_empty() {
        return Err("Provide `asset_dir` containing a `references/` folder.".into());
    }
    let args = build_analyze_ref_args(asset_dir, kind, nanobanana, turnaround);
    run_vforge_args(workspace, &args)
}

fn build_verify_ref_args(
    target: &str,
    ref_path: &str,
    solve_pose: bool,
    update_spec: bool,
) -> Vec<String> {
    let mut args = vec!["verify-ref".into(), target.trim().into()];
    if !ref_path.trim().is_empty() {
        args.extend(["--ref".into(), ref_path.trim().into()]);
    }
    if solve_pose {
        args.push("--solve-pose".into());
    }
    if update_spec {
        args.push("--update-spec".into());
    }
    args.push("--json".into());
    args
}

/// Runs Velum Forge v2.5 Stage 2.5 Reference Verification (`vforge verify-ref`):
/// solves camera pose and renders a 4-panel Ghost Overlay + Red/Cyan Diff sheet.
pub fn verify_ref(
    workspace: &Path,
    target: &str,
    ref_path: &str,
    solve_pose: bool,
    update_spec: bool,
) -> Result<Value, String> {
    if target.trim().is_empty() {
        return Err("Provide `target` (path to build_*.py script or .blend file).".into());
    }
    let args = build_verify_ref_args(target, ref_path, solve_pose, update_spec);
    run_vforge_args(workspace, &args)
}

fn build_verify_export_args(target: &str, fbx: &str, glb: &str, pure_python: bool) -> Vec<String> {
    let mut args = vec!["verify-export".into(), target.trim().into()];
    if !fbx.trim().is_empty() {
        args.extend(["--fbx".into(), fbx.trim().into()]);
    }
    if !glb.trim().is_empty() {
        args.extend(["--glb".into(), glb.trim().into()]);
    }
    if pure_python {
        args.push("--pure-python".into());
    }
    args.push("--json".into());
    args
}

/// Runs Velum Forge v2.5 Stage 6B post-export round-trip verification (`vforge verify-export`):
/// validates `.blend`/`.fbx`/`.glb` (ZERO_UV, NEG_VOL, glass, rigs, pure-Python GLB & PBR audits).
pub fn verify_export(
    workspace: &Path,
    target: &str,
    fbx: &str,
    glb: &str,
    pure_python: bool,
) -> Result<Value, String> {
    if target.trim().is_empty() {
        return Err("Provide `target` (asset directory or .blend path).".into());
    }
    let args = build_verify_export_args(target, fbx, glb, pure_python);
    run_vforge_args(workspace, &args)
}

fn build_brief_args(
    asset_dir: &str,
    kind: &str,
    subcategory: &str,
    write_brief: bool,
    as_json: bool,
) -> Vec<String> {
    let mut args = vec!["brief".into(), asset_dir.trim().into()];
    if !kind.trim().is_empty() {
        args.extend(["--kind".into(), kind.trim().into()]);
    }
    if !subcategory.trim().is_empty() {
        args.extend(["--subcategory".into(), subcategory.trim().into()]);
    }
    if write_brief {
        args.push("--write-brief".into());
    }
    if as_json {
        args.push("--json".into());
    }
    args
}

/// Builds or prints the Velum Forge v2.5 Stage 0 `asset_brief.json`, `PROPORTION_SHEET.md`,
/// and AI Agent Handoff Prompt (`vforge brief`).
pub fn build_brief(
    workspace: &Path,
    asset_dir: &str,
    kind: &str,
    subcategory: &str,
    write_brief: bool,
    as_json: bool,
) -> Result<Value, String> {
    if asset_dir.trim().is_empty() {
        return Err("Provide `asset_dir` to generate or inspect the Stage 0 brief.".into());
    }
    let args = build_brief_args(asset_dir, kind, subcategory, write_brief, as_json);
    run_vforge_args(workspace, &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_v25_analyze_ref_cli_args() {
        let args = build_analyze_ref_args("examples/cmp9_smg", "weapon", true, false);
        assert_eq!(
            args,
            vec![
                "analyze-ref",
                "examples/cmp9_smg",
                "--kind",
                "weapon",
                "--nanobanana",
            ]
        );
    }

    #[test]
    fn builds_v25_verify_ref_cli_args() {
        let args = build_verify_ref_args(
            "examples/cmp9_smg/build_cmp9_smg.py",
            "examples/cmp9_smg/references/side.png",
            true,
            true,
        );
        assert_eq!(
            args,
            vec![
                "verify-ref",
                "examples/cmp9_smg/build_cmp9_smg.py",
                "--ref",
                "examples/cmp9_smg/references/side.png",
                "--solve-pose",
                "--update-spec",
                "--json",
            ]
        );
    }

    #[test]
    fn builds_v25_verify_export_cli_args() {
        let args = build_verify_export_args(
            "examples/cmp9_smg",
            "",
            "examples/cmp9_smg/export/cmp9.glb",
            true,
        );
        assert_eq!(
            args,
            vec![
                "verify-export",
                "examples/cmp9_smg",
                "--glb",
                "examples/cmp9_smg/export/cmp9.glb",
                "--pure-python",
                "--json",
            ]
        );
    }

    #[test]
    fn builds_v25_brief_cli_args() {
        let args = build_brief_args("examples/cmp9_smg", "weapon", "smg", true, true);
        assert_eq!(
            args,
            vec![
                "brief",
                "examples/cmp9_smg",
                "--kind",
                "weapon",
                "--subcategory",
                "smg",
                "--write-brief",
                "--json",
            ]
        );
    }

    #[test]
    fn discovers_assets_from_asset_spec_and_build_scripts() {
        let dir = std::env::temp_dir().join("velum-forge-unit-test");
        let _ = fs::remove_dir_all(&dir);
        let asset_dir = dir.join("examples").join("test_boat");
        fs::create_dir_all(&asset_dir).unwrap();
        fs::write(
            asset_dir.join("asset_spec.json"),
            r#"{"name":"Test Boat","kind":"boat","detail_tier":"high"}"#,
        )
        .unwrap();
        fs::write(asset_dir.join("build_test_boat.py"), "# build").unwrap();
        let found = discover_assets(&dir);
        assert!(found
            .iter()
            .any(|a| a.name == "Test Boat" && a.kind == "boat" && a.detail_tier == "high"));
        let _ = fs::remove_dir_all(&dir);
    }
}
