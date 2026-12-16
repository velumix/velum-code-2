use super::*;

pub(super) fn field(value: &Value, key: &str) -> String {
    value[key]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(1000)
        .collect()
}
pub(super) fn parse_rpc_models(provider: Provider, value: &Value) -> Vec<Model> {
    let key = if provider == Provider::Muse {
        "models"
    } else {
        "data"
    };
    value[key]
        .as_array()
        .into_iter()
        .flatten()
        .take(500)
        .filter(|m| m["hidden"] != true)
        .filter_map(|entry| {
            let (id, label, variants) = if provider == Provider::Muse {
                (
                    field(entry, "modelId"),
                    field(entry, "displayLabel"),
                    &entry["variants"],
                )
            } else {
                (
                    field(entry, "model"),
                    field(entry, "displayName"),
                    &entry["supportedReasoningEfforts"],
                )
            };
            if id.is_empty()
                || (RunOptions {
                    model: id.clone(),
                    reasoning: String::new(),
                })
                .validate(provider)
                .is_err()
            {
                return None;
            }
            let efforts: Vec<String> = variants
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|effort| {
                    effort
                        .as_str()
                        .or_else(|| effort["reasoningEffort"].as_str())
                })
                .filter(|v| EFFORTS.contains(v))
                .map(str::to_owned)
                .collect();
            let mut default_effort = field(entry, "defaultReasoningEffort");
            // Muse's CLI starts at high; only offer it when this model supports it.
            if provider == Provider::Muse
                && default_effort.is_empty()
                && efforts.iter().any(|e| e == "high")
            {
                default_effort = "high".into();
            }
            let input_modalities: Vec<String> = entry["inputModalities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let service_tiers: Vec<ServiceTier> = entry["serviceTiers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|tier| {
                    let id = field(tier, "id");
                    if id.is_empty() {
                        return None;
                    }
                    let label = field(tier, "name");
                    Some(ServiceTier {
                        label: if label.is_empty() { id.clone() } else { label },
                        id,
                        description: field(tier, "description"),
                    })
                })
                .collect();
            Some(Model {
                label: if label.is_empty() { id.clone() } else { label },
                id,
                description: field(entry, "description"),
                efforts,
                default_effort,
                is_default: entry["isDefault"] == true,
                input_modalities,
                service_tiers,
                default_service_tier: field(entry, "defaultServiceTier"),
                specialty: field(entry, "modelSpecialty"),
            })
        })
        .collect()
}
pub(super) fn parse_agy_models(output: &str) -> Vec<Model> {
    let mut result: Vec<Model> = vec![];
    for line in output.lines().take(1000) {
        let line = line.trim();
        let Some((id, label)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let label = label.trim();
        if !id.contains('-')
            || label.is_empty()
            || id.starts_with('-')
            || id.ends_with(':')
            || (RunOptions {
                model: id.into(),
                reasoning: String::new(),
            })
            .validate(Provider::Antigravity)
            .is_err()
        {
            continue;
        }
        let effort = ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .find(|e| id.ends_with(&format!("-{e}")));
        let family = effort
            .map(|e| id.trim_end_matches(&format!("-{e}")))
            .unwrap_or(id);
        if let Some(existing) = result.iter_mut().find(|m| {
            m.id.rsplit_once('-')
                .is_some_and(|(base, _)| base == family)
        }) {
            if let Some(effort) = effort {
                if !existing.efforts.contains(&effort.into()) {
                    existing.efforts.push(effort.into());
                }
                continue;
            }
        }
        let label = if let Some(effort) = effort {
            let suffix = if effort == "xhigh" {
                " (XHigh)".to_string()
            } else {
                format!(" ({})", effort_label(effort))
            };
            label.strip_suffix(&suffix).unwrap_or(label)
        } else {
            label
        };
        result.push(Model {
            id: id.into(),
            label: label.into(),
            description: String::new(),
            efforts: effort.map(|e| vec![e.into()]).unwrap_or_default(),
            default_effort: effort.unwrap_or_default().into(),
            is_default: false,
            ..Default::default()
        });
    }
    for model in &mut result {
        model
            .efforts
            .sort_by_key(|e| EFFORTS.iter().position(|v| v == e).unwrap_or(99));
    }
    result
}
pub(super) fn effort_label(value: &str) -> String {
    let mut c = value.chars();
    c.next()
        .map(|first| first.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}
pub(super) fn resolve_defaults(models: &[Model], configured: RunOptions) -> RunOptions {
    // A configured model the catalog no longer returns (renamed or removed
    // upstream, e.g. a stale `model =` in `~/.codex/config.toml`) must not
    // become the picker default: fall back to the catalog's own default.
    // With an empty catalog the configured ID is kept for manual entry.
    let configured_missing = !configured.model.is_empty()
        && !models.is_empty()
        && !models.iter().any(|m| m.id == configured.model);
    let model_id = if configured.model.is_empty() || configured_missing {
        models
            .iter()
            .find(|m| m.is_default)
            .or_else(|| models.first())
            .map(|m| m.id.clone())
            .unwrap_or_default()
    } else {
        configured.model
    };
    let model = models.iter().find(|m| m.id == model_id);
    let reasoning = match model {
        Some(model) => [configured.reasoning.as_str(), model.default_effort.as_str()]
            .into_iter()
            .find(|effort| model.efforts.iter().any(|e| e == effort))
            .map(str::to_owned)
            .or_else(|| model.efforts.first().cloned())
            .unwrap_or_default(),
        None => configured.reasoning,
    };
    RunOptions {
        model: model_id,
        reasoning,
    }
}
pub(super) fn parse_claude_models(value: &Value) -> Vec<Model> {
    value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .take(500)
        .filter_map(|entry| {
            let id = field(entry, "value");
            if id.is_empty()
                || (RunOptions {
                    model: id.clone(),
                    reasoning: String::new(),
                })
                .validate(Provider::Claude)
                .is_err()
            {
                return None;
            }
            let efforts: Vec<String> = entry["supportedEffortLevels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|v| ["low", "medium", "high", "xhigh", "max"].contains(v))
                .map(str::to_owned)
                .collect();
            let default_effort = if efforts.iter().any(|e| e == "medium") {
                "medium".into()
            } else {
                efforts.first().cloned().unwrap_or_default()
            };
            let label = field(entry, "displayName");
            Some(Model {
                label: if label.is_empty() { id.clone() } else { label },
                is_default: id == "default",
                id,
                description: field(entry, "description"),
                efforts,
                default_effort,
                ..Default::default()
            })
        })
        .collect()
}
pub(super) fn discover_claude() -> Result<Catalog, String> {
    let path = Provider::Claude
        .resolve()
        .ok_or_else(|| Provider::Claude.missing())?;
    if !crate::provider_auth::claude_is_authenticated(&path) {
        return Err("Sign in to Claude to load available models, then refresh.".into());
    }
    let mut cmd = command_path(&path);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
    ]);
    let mut process = Process(
        crate::child_process::Child::spawn(&mut cmd)
            .map_err(|_| "Could not load Claude models.")?,
    );
    let mut input = process
        .0
        .stdin
        .take()
        .ok_or("Claude model discovery input unavailable.")?;
    let out = process
        .0
        .stdout
        .take()
        .ok_or("Claude model discovery output unavailable.")?;
    writeln!(
        input,
        "{}",
        json!({"type":"control_request","request_id":"velum-models","request":{"subtype":"initialize"}})
    )
    .and_then(|_| input.flush())
    .map_err(|_| "Could not request Claude models.")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out.take(2 * 1024 * 1024))
            .lines()
            .take(500)
            .map_while(Result::ok)
        {
            if line.len() > 1024 * 1024 {
                break;
            }
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if value["type"] == "control_response"
                    && value["response"]["request_id"] == "velum-models"
                {
                    let _ = tx.send(value);
                    break;
                }
            }
        }
    });
    let reply = rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "Claude took too long to list models. Check your sign-in and refresh.")?;
    drop(input);
    if reply["response"]["subtype"] != "success" {
        return Err("Sign in to Claude to load available models, then refresh.".into());
    }
    let models = parse_claude_models(&reply["response"]["response"]);
    Ok(Catalog {
        defaults: resolve_defaults(&models, RunOptions::default()),
        notice: models
            .is_empty()
            .then(|| "The CLI returned no selectable models. Refresh or enter a model ID.".into()),
        models,
    })
}
pub(super) fn parse_bonsai_models(value: &Value) -> Vec<Model> {
    value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .take(50)
        .filter_map(|entry| {
            let id = field(entry, "id");
            if id.is_empty()
                || (RunOptions {
                    model: id.clone(),
                    reasoning: String::new(),
                })
                .validate(Provider::Bonsai)
                .is_err()
            {
                return None;
            }
            let efforts: Vec<String> = entry["efforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|v| ["none", "low", "medium", "xhigh"].contains(v))
                .map(str::to_owned)
                .collect();
            let default_effort = field(entry, "default_effort");
            let default_effort = if !default_effort.is_empty() && efforts.contains(&default_effort)
            {
                default_effort
            } else if efforts.iter().any(|e| e == "medium") {
                "medium".into()
            } else {
                efforts.first().cloned().unwrap_or_default()
            };
            let label = field(entry, "label");
            Some(Model {
                label: if label.is_empty() { id.clone() } else { label },
                is_default: entry["is_default"].as_bool().unwrap_or(false),
                id,
                description: field(entry, "description"),
                efforts,
                default_effort,
                ..Default::default()
            })
        })
        .collect()
}
pub(super) fn discover_bonsai() -> Result<Catalog, String> {
    let mut cmd = command(Provider::Bonsai)?;
    cmd.args(["models", "--json"]).stdin(Stdio::null());
    let mut process = Process(
        crate::child_process::Child::spawn(&mut cmd)
            .map_err(|_| "Could not launch Bonsai CLI for model discovery.")?,
    );
    let mut out = process
        .0
        .stdout
        .take()
        .ok_or("Bonsai model output unavailable.")?
        .take(256 * 1024);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut data = String::new();
        let _ = out.read_to_string(&mut data);
        let _ = tx.send(data);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let output = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "Bonsai took too long to list models. Refresh to try again.")?;
    let status = loop {
        if let Some(status) = process
            .0
            .try_wait()
            .map_err(|_| "Bonsai model discovery stopped.")?
        {
            break status;
        }
        if Instant::now() >= deadline {
            return Err("Bonsai took too long to list models. Refresh to try again.".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        return Err("Bonsai model discovery exited with an error.".into());
    }
    let parsed: Value =
        serde_json::from_str(&output).map_err(|_| "Bonsai returned invalid model catalog JSON.")?;
    let models = parse_bonsai_models(&parsed);
    Ok(Catalog {
        defaults: resolve_defaults(&models, RunOptions::default()),
        notice: models
            .is_empty()
            .then(|| "Bonsai returned no selectable models. Refresh or enter a model ID.".into()),
        models,
    })
}
/// `opencode models` prints one `provider/model` id per line; `mimo models`
/// appends ` — window 1.05M, compacts at 944K`, kept as the description.
pub(super) fn parse_opencode_models(provider: Provider, output: &str) -> Vec<Model> {
    let mut result: Vec<Model> = vec![];
    for line in output.lines().take(1000) {
        let line = line.trim();
        let id = line.split_whitespace().next().unwrap_or_default();
        let description = line[id.len()..]
            .trim()
            .trim_start_matches(['—', '-'])
            .trim();
        if id.is_empty()
            || !id.contains('/')
            || id.starts_with('-')
            || (RunOptions {
                model: id.into(),
                reasoning: String::new(),
            })
            .validate(provider)
            .is_err()
        {
            continue;
        }
        if result.iter().any(|m: &Model| m.id == id) {
            continue;
        }
        result.push(Model {
            label: id.into(),
            id: id.into(),
            description: description.into(),
            efforts: vec![],
            default_effort: String::new(),
            is_default: false,
            ..Default::default()
        });
    }
    result
}

pub(super) fn discover_opencode(provider: Provider) -> Result<Catalog, String> {
    let label = provider.label();
    let mut cmd = command(provider)?;
    cmd.arg("models").stdin(Stdio::null());
    let mut process = Process(
        crate::child_process::Child::spawn(&mut cmd)
            .map_err(|_| format!("Could not load {label} models."))?,
    );
    let mut out = process
        .0
        .stdout
        .take()
        .ok_or("Model output unavailable.")?
        .take(1024 * 1024);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut data = String::new();
        let _ = out.read_to_string(&mut data);
        let _ = tx.send(data);
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let output = rx
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| format!("{label} took too long to list models. Refresh to try again."))?;
    let status = loop {
        if let Some(status) = process
            .0
            .try_wait()
            .map_err(|_| format!("{label} model discovery stopped."))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{label} took too long to list models. Refresh to try again."
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        return Err(format!(
            "Sign in to {label} to load available models, then refresh."
        ));
    }
    let models = parse_opencode_models(provider, &output);
    let notice = if models.is_empty() {
        Some("The CLI returned no selectable models. Refresh or enter a model ID.".into())
    } else if provider == Provider::MiMo && !mimo_signed_in() {
        // `mimo models` lists models without credentials; turns then 401.
        Some("No saved MiMo Code credentials. Run `mimo providers login` in the Terminal view, then refresh.".into())
    } else {
        None
    };
    Ok(Catalog {
        defaults: resolve_defaults(&models, RunOptions::default()),
        notice,
        models,
    })
}

/// MiMo Code (like OpenCode) keeps logins in `<XDG data>/mimocode/auth.json`.
pub(super) fn mimo_signed_in() -> bool {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::pty::home_dir().join(".local/share"));
    std::fs::read(data.join("mimocode/auth.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.as_object().map(|o| !o.is_empty()))
        .unwrap_or(false)
}

/// SubQ's catalog is static: Savant is the only chat model family, and the
/// API key (not a CLI login) decides access.
pub(super) fn discover_subq() -> Result<Catalog, String> {
    let efforts = || vec!["low".into(), "high".into(), "max".into()];
    let models = vec![
        Model {
            id: "subq-savant-1.4".into(),
            label: "SubQ Savant 1.4".into(),
            description: "4M-token long-context reasoning · $0.10 in / $0.50 out per 1M".into(),
            efforts: efforts(),
            default_effort: "high".into(),
            is_default: true,
            ..Default::default()
        },
        Model {
            id: "subq-savant-latest".into(),
            label: "SubQ Savant (latest)".into(),
            description: "Alias that follows the newest Savant release".into(),
            efforts: efforts(),
            default_effort: "high".into(),
            is_default: false,
            ..Default::default()
        },
    ];
    Ok(Catalog {
        defaults: resolve_defaults(&models, RunOptions::default()),
        notice: (!crate::subq::key_status().configured)
            .then(|| "Add your SubQ API key (SubQ API key button) before the first turn.".into()),
        models,
    })
}

/// SillyTavern's catalog comes from the bridge's `models` (the connection ST
/// is configured to use, plus the `current` alias). The ST server must be
/// running for turns, but catalog discovery only needs the bridge.
pub(super) fn discover_sillytavern() -> Result<Catalog, String> {
    let mut cmd = command(Provider::SillyTavern)?;
    cmd.arg("models").stdin(Stdio::null());
    let mut process =
        Process(crate::child_process::Child::spawn(&mut cmd).map_err(|_| {
            "Could not launch the SillyTavern bridge for model discovery.".to_string()
        })?);
    let mut out = process
        .0
        .stdout
        .take()
        .ok_or("SillyTavern model output unavailable.")?
        .take(256 * 1024);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut data = String::new();
        let _ = out.read_to_string(&mut data);
        let _ = tx.send(data);
    });
    let output = rx
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| "SillyTavern model discovery timed out.".to_string())?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if process
            .0
            .try_wait()
            .map_err(|_| "SillyTavern model discovery stopped.".to_string())?
            .is_some()
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err("SillyTavern took too long to list models. Refresh to try again.".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut models = parse_opencode_models(Provider::SillyTavern, &output);
    if models.is_empty() {
        models.push(Model {
            id: "current".into(),
            label: "SillyTavern current connection".into(),
            description: "Uses the Chat Completion connection configured in SillyTavern".into(),
            efforts: vec![],
            default_effort: String::new(),
            is_default: true,
            ..Default::default()
        });
    }
    for model in &mut models {
        model.efforts = vec![];
        model.default_effort = String::new();
    }
    Ok(Catalog {
        defaults: resolve_defaults(&models, RunOptions::default()),
        notice: Some(
            "Uses your running SillyTavern server (default http://127.0.0.1:8000) and the Chat Completion connection configured there. Chat only; no tools.".into(),
        ),
        models,
    })
}

fn discover_hermes() -> Result<Catalog, String> {
    let mut configured = RunOptions::default();
    let config_candidates = [
        std::env::var_os("HERMES_HOME").map(|h| std::path::PathBuf::from(h).join("config.yaml")),
        std::env::var_os("LOCALAPPDATA")
            .map(|l| std::path::PathBuf::from(l).join("hermes/config.yaml")),
        Some(crate::pty::home_dir().join(".hermes/config.yaml")),
    ];
    for path in config_candidates.into_iter().flatten() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let mut in_model = false;
            for line in text.lines() {
                let trimmed = line.trim();
                if !line.starts_with(' ') && !line.starts_with('\t') {
                    in_model = trimmed == "model:";
                    continue;
                }
                if in_model {
                    if let Some(val) = trimmed.strip_prefix("default:") {
                        let v = val.trim().trim_matches(|c| c == '"' || c == '\'');
                        if !v.is_empty() {
                            configured.model = v.to_string();
                        }
                    }
                }
            }
            if !configured.model.is_empty() {
                break;
            }
        }
    }
    let efforts: Vec<String> = [
        "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let mut models = Vec::new();
    if !configured.model.is_empty() {
        models.push(Model {
            id: configured.model.clone(),
            label: format!("{} (Hermes default)", configured.model),
            description: "Configured default model from Hermes config.yaml".into(),
            efforts: efforts.clone(),
            default_effort: String::new(),
            is_default: true,
            ..Default::default()
        });
    } else {
        models.push(Model {
            id: String::new(),
            label: "Hermes configured default".into(),
            description: "Uses the active model and provider configured in Hermes Agent".into(),
            efforts: efforts.clone(),
            default_effort: String::new(),
            is_default: true,
            ..Default::default()
        });
    }
    Ok(Catalog {
        defaults: resolve_defaults(&models, configured),
        notice: Some(
            "Runs Hermes Agent via `hermes chat --format stream-json`. Supports Hermes skills, memory, multi-provider routing, and reasoning levels.".into(),
        ),
        models,
    })
}

pub(super) fn discover(provider: Provider) -> Result<Catalog, String> {
    if provider == Provider::Hermes {
        return discover_hermes();
    }
    if provider == Provider::SubQ {
        return discover_subq();
    }
    if provider == Provider::SillyTavern {
        return discover_sillytavern();
    }
    if matches!(provider, Provider::OpenCode | Provider::MiMo) {
        return discover_opencode(provider);
    }
    if provider == Provider::Bonsai {
        return discover_bonsai();
    }
    if provider == Provider::Claude {
        return discover_claude();
    }
    if provider == Provider::Antigravity {
        let mut cmd = command(provider)?;
        cmd.arg("models").stdin(Stdio::null());
        let mut process = Process(
            crate::child_process::Child::spawn(&mut cmd)
                .map_err(|_| "Could not load Antigravity models.")?,
        );
        let mut out = process
            .0
            .stdout
            .take()
            .ok_or("Model output unavailable.")?
            .take(1024 * 1024);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut data = String::new();
            let _ = out.read_to_string(&mut data);
            let _ = tx.send(data);
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let output = rx.recv_timeout(Duration::from_secs(15)).map_err(|_| {
            "Antigravity took too long to list models. Check your connection and refresh."
        })?;
        let status = loop {
            if let Some(status) = process
                .0
                .try_wait()
                .map_err(|_| "Antigravity model discovery stopped.")?
            {
                break status;
            }
            if Instant::now() >= deadline {
                return Err(
                    "Antigravity took too long to list models. Refresh to try again.".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if !status.success() {
            return Err("Sign in to Antigravity to load available models, then refresh.".into());
        }
        let models = parse_agy_models(&output);
        return Ok(Catalog {
            defaults: resolve_defaults(&models, RunOptions::default()),
            notice: models.is_empty().then(|| {
                "The CLI returned no selectable models. Refresh or enter a model ID.".into()
            }),
            models,
        });
    }
    let mut rpc = Rpc::start(provider)?;
    let mut models = vec![];
    let mut cursor = Value::Null;
    for id in 1..=10 {
        let params = if provider == Provider::Muse {
            json!({})
        } else {
            json!({"limit":100,"includeHidden":false,"cursor":cursor})
        };
        let page = rpc.request(id, "model/list", params)?;
        models.extend(parse_rpc_models(provider, &page));
        cursor = page["nextCursor"].clone();
        if provider == Provider::Muse || cursor.is_null() {
            break;
        }
    }
    models.dedup_by(|a, b| a.id == b.id);
    let mut configured = RunOptions::default();
    if provider == Provider::Codex {
        // Read only the model preferences, never return the rest of the CLI config.
        rpc.deadline = rpc.deadline.min(Instant::now() + Duration::from_secs(2));
        if let Ok(value) = rpc.request(20, "config/read", json!({"includeLayers":false})) {
            let candidate = RunOptions {
                model: field(&value["config"], "model"),
                reasoning: field(&value["config"], "model_reasoning_effort"),
            };
            if candidate.validate(provider).is_ok() {
                configured = candidate;
            }
        }
    }
    Ok(Catalog {
        defaults: resolve_defaults(&models, configured),
        notice: models
            .is_empty()
            .then(|| "The CLI returned no model catalog. Refresh or enter a model ID.".into()),
        models,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, efforts: &[&str], default_effort: &str, is_default: bool) -> Model {
        Model {
            id: id.into(),
            label: id.into(),
            description: String::new(),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            default_effort: default_effort.into(),
            is_default,
            input_modalities: vec![],
            service_tiers: vec![],
            default_service_tier: String::new(),
            specialty: String::new(),
        }
    }

    fn codex_catalog() -> Vec<Model> {
        vec![
            model(
                "gpt-6-astra",
                &["low", "medium", "high", "xhigh", "max", "ultra"],
                "low",
                true,
            ),
            model(
                "gpt-6-sol",
                &["low", "medium", "high", "xhigh", "max", "ultra"],
                "medium",
                false,
            ),
        ]
    }

    #[test]
    fn stale_configured_model_falls_back_to_catalog_default() {
        // `~/.codex/config.toml` can name a model the account catalog no
        // longer returns (renamed/removed upstream). The picker default must
        // be a model that actually exists, with a supported effort.
        let defaults = resolve_defaults(
            &codex_catalog(),
            RunOptions {
                model: "gpt-6.3-astra".into(),
                reasoning: "high".into(),
            },
        );
        assert_eq!(defaults.model, "gpt-6-astra");
        assert!(["low", "medium", "high", "xhigh", "max", "ultra"]
            .contains(&defaults.reasoning.as_str()));
    }

    #[test]
    fn valid_configured_model_is_kept() {
        let defaults = resolve_defaults(
            &codex_catalog(),
            RunOptions {
                model: "gpt-6-sol".into(),
                reasoning: "xhigh".into(),
            },
        );
        assert_eq!(defaults.model, "gpt-6-sol");
        assert_eq!(defaults.reasoning, "xhigh");
    }

    #[test]
    fn parses_current_codex_model_list_fields() {
        // Shape returned by Codex CLI 0.157 `model/list` (app-server v2):
        // hidden entries are dropped, `ultra` is a supported effort, and the
        // service-tier / modality / specialty metadata is retained.
        let page = json!({"data": [
            {
                "id": "gpt-6-astra",
                "model": "gpt-6-astra",
                "displayName": "GPT-6-Astra",
                "description": "Previous generation model for complex coding and professional work.",
                "hidden": false,
                "supportedReasoningEfforts": [
                    {"reasoningEffort": "low", "description": "Fast responses with lighter reasoning"},
                    {"reasoningEffort": "ultra", "description": "Maximum reasoning with automatic task delegation"}
                ],
                "defaultReasoningEffort": "low",
                "inputModalities": ["text", "image"],
                "serviceTiers": [{"id": "priority", "name": "Fast", "description": "2x speed, increased usage"}],
                "defaultServiceTier": null,
                "modelSpecialty": null,
                "isDefault": true
            },
            {
                "id": "codex-auto-review",
                "model": "codex-auto-review",
                "displayName": "Codex Auto Review",
                "description": "Internal review model.",
                "hidden": true,
                "supportedReasoningEfforts": [{"reasoningEffort": "medium", "description": ""}],
                "defaultReasoningEffort": "medium",
                "inputModalities": ["text"],
                "serviceTiers": [],
                "isDefault": false
            }
        ], "nextCursor": null});
        let models = parse_rpc_models(Provider::Codex, &page);
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.id, "gpt-6-astra");
        assert_eq!(model.label, "GPT-6-Astra");
        assert!(model.is_default);
        assert_eq!(model.efforts, vec!["low".to_string(), "ultra".to_string()]);
        assert_eq!(model.default_effort, "low");
        assert_eq!(
            model.input_modalities,
            vec!["text".to_string(), "image".to_string()]
        );
        assert_eq!(model.service_tiers.len(), 1);
        assert_eq!(model.service_tiers[0].id, "priority");
        assert_eq!(model.service_tiers[0].label, "Fast");
        assert_eq!(model.default_service_tier, "");
        assert_eq!(model.specialty, "");
    }

    #[test]
    fn parses_codex_0178_astra_63_with_persistent_and_audio() {
        let page = json!({"data": [
            {
                "id": "gpt-6.3-astra",
                "model": "gpt-6.3-astra",
                "displayName": "GPT-6.3-Astra",
                "description": "Our most capable and intuitive model.",
                "hidden": false,
                "supportedReasoningEfforts": [
                    {"reasoningEffort": "low", "description": "Fast responses with lighter reasoning"},
                    {"reasoningEffort": "medium", "description": "Balanced"},
                    {"reasoningEffort": "ultra", "description": "Maximum reasoning with automatic task delegation"},
                    {"reasoningEffort": "persistent", "description": "Keep working on long-running tasks"}
                ],
                "defaultReasoningEffort": "medium",
                "inputModalities": ["text", "image", "audio"],
                "serviceTiers": [{"id": "priority", "name": "Fast", "description": "2x speed, increased usage"}],
                "isDefault": true
            }
        ], "nextCursor": null});
        let models = parse_rpc_models(Provider::Codex, &page);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-6.3-astra");
        assert_eq!(models[0].label, "GPT-6.3-Astra");
        assert_eq!(
            models[0].efforts,
            vec!["low", "medium", "ultra", "persistent"]
        );
        assert_eq!(models[0].input_modalities, vec!["text", "image", "audio"]);
    }

    #[test]
    fn configured_model_kept_when_catalog_empty() {
        let defaults = resolve_defaults(
            &[],
            RunOptions {
                model: "manual-model".into(),
                reasoning: "high".into(),
            },
        );
        assert_eq!(defaults.model, "manual-model");
        assert_eq!(defaults.reasoning, "high");
    }
}
