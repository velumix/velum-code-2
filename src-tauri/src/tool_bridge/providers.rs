use super::*;

/// OpenCode-style `mcp` overlay; the adapter inherits the turn's token/URL env.
pub(super) fn mimo_mcp_overlay(exe: &Path) -> String {
    json!({
        "mcp": {
            SERVER_NAME: {
                "type": "local",
                "command": [exe, "--velum-tool-stdio"],
                "enabled": true,
            }
        }
    })
    .to_string()
}

pub(super) fn provider_config(provider: crate::providers::Provider) -> Option<PathBuf> {
    match provider {
        crate::providers::Provider::Muse => Some(
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| crate::pty::home_dir().join(".config"))
                .join("muse/settings.json"),
        ),
        crate::providers::Provider::Antigravity => {
            Some(crate::pty::home_dir().join(".gemini/config/mcp_config.json"))
        }
        _ => None,
    }
}

pub(super) fn register_provider(
    provider: crate::providers::Provider,
    remove: bool,
) -> Result<(), String> {
    let Some(path) = provider_config(provider) else {
        return Ok(());
    };
    let exe = std::env::current_exe().map_err(|_| "Cannot locate Velum's adapter.")?;
    update_provider_config(
        &path,
        &exe,
        remove,
        provider == crate::providers::Provider::Muse,
    )
}

pub(super) fn update_provider_config(
    path: &Path,
    exe: &Path,
    remove: bool,
    muse: bool,
) -> Result<(), String> {
    if path.exists()
        && crate::workspace_tools::linked(
            &std::fs::symlink_metadata(path).map_err(|_| "Cannot inspect provider settings.")?,
        )
    {
        return Err(
            "Provider configuration is a link; edit its Velum registration manually.".into(),
        );
    }
    let bytes = if path.exists() {
        std::fs::read(path).map_err(|_| "Cannot read provider MCP configuration.")?
    } else {
        vec![]
    };
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("Provider configuration exceeds 2 MiB; register Velum manually.".into());
    }
    let mut config: Value = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).map_err(|_| {
            "Provider configuration is invalid JSON; fix it before connecting Velum tools."
        })?
    };
    let object = config
        .as_object_mut()
        .ok_or("Expected an object in provider configuration.")?;
    let servers_key = if muse {
        let schema = object.entry("schema_version").or_insert(json!(1));
        if *schema != json!(1) {
            return Err("Unsupported Muse settings schema; expected schema_version 1.".into());
        }
        if object.contains_key("mcpServers") && object.contains_key("mcp_servers") {
            return Err("Muse settings contain both MCP spellings. Resolve that ambiguity before connecting Velum.".into());
        }
        if object.contains_key("mcp_servers") {
            "mcp_servers"
        } else {
            "mcpServers"
        }
    } else {
        "mcpServers"
    };
    let servers = object
        .entry(servers_key)
        .or_insert(json!({}))
        .as_object_mut()
        .ok_or("Expected mcpServers to be an object.")?;
    if remove && !servers.contains_key(SERVER_NAME) {
        return Ok(());
    }
    let mut managed = json!({"command":exe,"args":["--velum-tool-stdio"]});
    if let Some(existing) = servers.get(SERVER_NAME) {
        if existing["args"] != json!(["--velum-tool-stdio"])
            || existing["command"]
                .as_str()
                .and_then(|p| Path::new(p).file_name())
                != exe.file_name()
        {
            return Err("The velum_code MCP name is already used by another configuration. Rename that entry before connecting.".into());
        }
        // Keep provider policy, timeouts and user overrides on our entry.
        managed = existing.clone();
        managed["command"] = json!(exe);
    }
    if muse && !remove {
        // Muse clears the inherited MCP environment. References expand only
        // in memory; an absent variable stays empty in standalone sessions.
        let object = managed
            .as_object_mut()
            .ok_or("Expected Velum MCP settings to be an object.")?;
        let env = object
            .entry("env")
            .or_insert(json!({}))
            .as_object_mut()
            .ok_or("Expected Velum MCP env to be an object.")?;
        env.insert(TOKEN_ENV.into(), json!(format!("${{{TOKEN_ENV}:-}}")));
        env.insert(URL_ENV.into(), json!(format!("${{{URL_ENV}:-}}")));
        let object = managed
            .as_object_mut()
            .ok_or("Expected Velum MCP settings to be an object.")?;
        if !object.contains_key("mode") && !object.contains_key("required") {
            object.insert("mode".into(), json!("optional"));
        }
        object
            .entry("framing")
            .or_insert(json!("line_delimited_json"));
    }
    if remove {
        servers.remove(SERVER_NAME);
    } else {
        servers.insert(SERVER_NAME.into(), managed);
    }
    let updated = serde_json::to_vec_pretty(&config)
        .map_err(|error| format!("Could not encode the provider configuration: {error}"))?;
    if config == serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null) {
        return Ok(());
    }
    // Keep the user's exact original once. Never print config contents or
    // credentials. Existing servers, policy and authentication stay in place.
    if !bytes.is_empty() {
        let backup = path.with_extension("json.before-velum-tools");
        if !backup.exists() {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&backup)
                .map_err(|_| "Cannot preserve the original provider configuration.")?;
            file.write_all(&bytes)
                .map_err(|_| "Cannot save provider configuration backup.")?;
        }
    }
    if (path.exists()
        && std::fs::read(path).map_err(|_| "Cannot recheck provider settings.")? != bytes)
        || (!path.exists() && !bytes.is_empty())
    {
        return Err(
            "Provider settings changed while connecting. Retry to preserve the latest edits."
                .into(),
        );
    }
    crate::storage::write_bytes(path, &updated)
}
