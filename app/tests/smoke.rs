//! Isolated desktop shell smoke & architecture boundary contracts.
//!
//! Run directly via:
//!   cargo test-sys --tier smoke
//!   cargo test -p velum-code-2 --test smoke

use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::time::Duration;
use velum_testkit::{assert_json_subset, ProcessProbe, Scenario};

#[test]
fn app_tool_adapter_stdio_mcp_handshake() {
    let mut sc = Scenario::new("app_tool_adapter_stdio_mcp_handshake", "smoke");
    let app_bin = env!("CARGO_BIN_EXE_velum-code-2");

    sc.step("mcp_initialize_tools_list_and_fail_closed", |env| {
        let probe = ProcessProbe::new(app_bin, env);
        let mut mcp = probe.spawn_mcp_stdio(&["--velum-tool-stdio"])?;

        let init_reply = mcp.request(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "velum-testkit", "version": "0.1.0" }
                }
            }),
            Duration::from_secs(5),
        )?;
        assert_json_subset(
            &init_reply,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "serverInfo": { "name": "velum_code" }
                }
            }),
        )?;

        let list_reply = mcp.request(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list",
                "params": {}
            }),
            Duration::from_secs(5),
        )?;
        assert_json_subset(
            &list_reply,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": { "tools": [] }
            }),
        )?;

        // Offline adapter must fail closed when invoked outside a Velum session.
        let denied = mcp.request(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "beads_prime", "arguments": {} }
            }),
            Duration::from_secs(5),
        )?;
        assert_json_subset(
            &denied,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "error": { "code": -32000 }
            }),
        )?;

        mcp.close_and_wait(Duration::from_secs(5))?;
        if env.config_dir().join("crash.log").exists() {
            return Err("unexpected crash.log generated during --velum-tool-stdio probe".into());
        }
        Ok::<_, String>(())
    });

    sc.finish();
}

#[test]
fn builtin_themes_and_assets_contract() {
    let mut sc = Scenario::new("builtin_themes_and_assets_contract", "smoke");
    let app_dir = Path::new(env!("CARGO_MANIFEST_DIR"));

    sc.step("verify_core_assets_and_extension_host", |_env| {
        for rel in [
            "assets/velum.ico",
            "assets/velum.png",
            "assets/velum.svg",
            "ext-host/host.cjs",
        ] {
            let full = app_dir.join(rel);
            let meta = fs::metadata(&full)
                .map_err(|e| format!("missing required asset {}: {e}", full.display()))?;
            if meta.len() == 0 {
                return Err(format!("asset {} is empty", full.display()));
            }
        }
        Ok::<_, String>(())
    });

    sc.step("verify_builtin_theme_json_contracts", |_env| {
        let themes_dir = app_dir.join("assets").join("themes");
        let entries = fs::read_dir(&themes_dir)
            .map_err(|e| format!("failed reading {}: {e}", themes_dir.display()))?;
        let mut count = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            count += 1;
            let raw = fs::read_to_string(&path)
                .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
            let val: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid theme JSON {}: {e}", path.display()))?;
            let themes = val
                .get("themes")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("{} missing `themes` array", path.display()))?;
            if themes.is_empty() {
                return Err(format!("{} has empty `themes` array", path.display()));
            }
            for theme in themes {
                let appearance = theme
                    .get("appearance")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !matches!(appearance, "dark" | "light") {
                    return Err(format!(
                        "{} has invalid appearance `{appearance}`",
                        path.display()
                    ));
                }
                let style = theme
                    .get("style")
                    .and_then(Value::as_object)
                    .ok_or_else(|| format!("{} theme entry missing `style`", path.display()))?;
                for key in [
                    "editor.background",
                    "editor.foreground",
                    "surface.background",
                ] {
                    if !style.contains_key(key) {
                        return Err(format!(
                            "{} missing required style token `{key}`",
                            path.display()
                        ));
                    }
                }
            }
        }
        if count < 4 {
            return Err(format!("expected at least 4 builtin themes, found {count}"));
        }
        Ok::<_, String>(())
    });

    sc.finish();
}

#[test]
fn architecture_boundaries_contract() {
    let mut sc = Scenario::new("architecture_boundaries_contract", "smoke");
    let app_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");

    sc.step("verify_forge_consolidated_to_vsx_extension", |_env| {
        for forbidden in ["forge.rs", "workspace/forge.rs"] {
            let path = app_src.join(forbidden);
            if path.exists() {
                return Err(format!(
                    "built-in Forge UI file {} should remain removed (Forge runs via velumix.velum-forge VSX)",
                    path.display()
                ));
            }
        }
        let main_rs = fs::read_to_string(app_src.join("main.rs"))
            .map_err(|e| format!("failed reading app/src/main.rs: {e}"))?;
        if main_rs.contains("ViewKind::Forge") || main_rs.contains("mod forge;") {
            return Err("app/src/main.rs still references removed built-in Forge UI".into());
        }
        Ok::<_, String>(())
    });

    sc.finish();
}
