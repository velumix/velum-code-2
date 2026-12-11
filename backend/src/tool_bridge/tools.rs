use super::*;

pub(super) fn call_bonsai_swarm(
    name: &str,
    workspace: &Path,
    args: &Value,
) -> Result<Value, String> {
    let exe = crate::providers::Provider::Bonsai
        .resolve()
        .ok_or_else(|| "Bonsai CLI is required for multi-provider swarm delegation.".to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["swarm-call", "--tool", name, "--workspace"])
        .arg(workspace)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to invoke swarm runner: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let payload = serde_json::to_vec(args).map_err(|e| e.to_string())?;
        stdin
            .write_all(&payload)
            .map_err(|e| format!("Failed writing swarm arguments: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Swarm execution failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if let Ok(parsed) = serde_json::from_str::<Value>(&stdout) {
        if parsed.get("error").is_some() && !out.status.success() {
            return Err(parsed["error"]
                .as_str()
                .unwrap_or("Swarm call failed.")
                .to_owned());
        }
        return Ok(parsed);
    }
    if out.status.success() {
        Ok(json!({"output": stdout}))
    } else {
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

pub(super) fn vault_search(
    inner: &Inner,
    scope: &Scope,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Value, String> {
    let workspace = scope.workspace.to_string_lossy();
    let shared_allowed = scope.shared_vault
        && scope
            .bot
            .as_deref()
            .map(|id| {
                inner
                    .app
                    .state::<crate::bots::Store>()
                    .get(id)
                    .map(|b| b.shared_memory)
            })
            .transpose()?
            .unwrap_or(true);
    let mut ranked: Vec<crate::memory::RankedNote> = vec![];
    let mut warnings = vec![];
    let want = offset.saturating_add(limit.clamp(1, 8));
    if shared_allowed {
        let store = inner.app.state::<crate::memory::Store>();
        let view = store.request(
            &workspace,
            crate::memory::Request::List {
                query: String::new(),
            },
        )?;
        if view.settings.enabled {
            ranked.extend(store.ranked_notes(&workspace, query, want.max(1))?);
        }
        if let Some(w) = view.warning {
            warnings.push(w);
        }
    }
    if let Some(bot) = &scope.bot {
        let store = inner.app.state::<crate::bots::Store>().memory(bot)?;
        let own = store.request(
            &workspace,
            crate::memory::Request::List {
                query: String::new(),
            },
        )?;
        if own.settings.enabled {
            ranked.extend(store.ranked_notes(&workspace, query, want.max(1))?);
        }
        if let Some(w) = own.warning {
            warnings.push(w);
        }
    }
    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    ranked.dedup_by(|a, b| a.id == b.id);
    let total = ranked.len();
    let limit = limit.clamp(1, 8);
    let results: Vec<_> = ranked
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|n| json!({"id":n.id,"title":n.title,"tags":n.tags,"scope":n.scope,"excerpt":n.excerpt,"score":n.score,"reason":n.reason}))
        .collect();
    let next = offset.saturating_add(results.len());
    Ok(
        json!({"notes":results,"total":total,"next_offset":(next<total).then_some(next),"warnings":warnings,"reference_only":true,"ranked":true}),
    )
}
