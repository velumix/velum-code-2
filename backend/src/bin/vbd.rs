//! `vbd` — Standalone Rust CLI for Velum Beads + Gas Town work-graph orchestration.

use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process,
};
use velum_code_lib::beads::{
    self, BeadKind, BeadStatus, CreateBeadInput, DepKind, MoleculeTemplate, UpdateBeadInput,
};

fn usage() -> &'static str {
    "vbd — Velum Beads (Rust Gas Town + Beads CLI)

USAGE:
  vbd [--workspace <DIR>] [--json] <COMMAND> [ARGS...]

COMMANDS:
  init [--prefix <PFX>]
  create <TITLE> [-t task|bug|feature|epic|convoy|molecule|wisp] [-p 0..4]
         [--parent <ID>] [--desc <TEXT>] [--label <TAG>] [--blocked-by <ID>]
  list [--status open|in_progress|blocked|closed] [--kind <KIND>] [--query <Q>]
  ready [--limit <N>]
  search <QUERY> [--limit <N>]
  show <ID>
  update <ID> [--title <T>] [--desc <D>] [--status <S>] [-p 0..4] [--parent <P>]
  reopen <ID>
  dep add|rm <BEAD_ID> <TARGET_ID> [--kind blocks|parent_child|related|discovered_from]
  convoy create <TITLE> [--desc <D>] [-p 0..4] [--bead <ID>]...
  claim <ID> --agent <NAME>
  release <ID>
  note <ID> <TEXT>
  close <ID> [--summary <TEXT>] [--burn]
  hook pin <AGENT> <BEAD_ID> [--role <ROLE>] [--branch <BR>] [--note <TEXT>]
  hook check|clear|list [AGENT]
  mail send <FROM> <TO> <SUBJECT> [--body <B>] [--bead <ID>]
  mail read [--agent <A>] [--all]
  mail ack <MAIL_ID>
  agent register <NAME> [--role <ROLE>]
  agent list
  mol pour <TEMPLATE_OR_JSON_FILE> --title <TITLE> [-p 0..4]
  remember <KEY> <FACT> [--tag <TAG>]
  recall [QUERY]
  forget <KEY>
  sync
  hooks-install [--agents-md]
  compact
  prime [--agent <NAME>]"
}

fn flag_value(args: &[String], names: &[&str]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if names.contains(&args[i].as_str()) && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn flag_values(args: &[String], names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if names.contains(&args[i].as_str()) && i + 1 < args.len() {
            out.push(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn has_flag(args: &[String], names: &[&str]) -> bool {
    args.iter().any(|a| names.contains(&a.as_str()))
}

fn positional_args(args: &[String], value_flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let cur = args[i].as_str();
        if value_flags.contains(&cur) {
            i += 2;
            continue;
        }
        if cur.starts_with('-') {
            i += 1;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out
}

fn run(workspace: &Path, cmd: &str, args: &[String]) -> Result<Value, String> {
    match cmd {
        "init" => {
            let prefix = flag_value(args, &["--prefix", "-P"]);
            beads::init(workspace, prefix.as_deref())
        }
        "create" => {
            let pos = positional_args(
                args,
                &[
                    "-t",
                    "--kind",
                    "-p",
                    "--priority",
                    "--parent",
                    "--desc",
                    "-d",
                    "--label",
                    "-l",
                    "--blocked-by",
                ],
            );
            let title = pos
                .first()
                .cloned()
                .ok_or_else(|| "Usage: vbd create <TITLE>".to_string())?;
            let kind = match flag_value(args, &["-t", "--kind"]) {
                Some(raw) => BeadKind::parse(&raw)?,
                None => BeadKind::Task,
            };
            let priority = flag_value(args, &["-p", "--priority"])
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(2);
            let bead = beads::create_bead(
                workspace,
                CreateBeadInput {
                    title,
                    description: flag_value(args, &["--desc", "-d"]).unwrap_or_default(),
                    kind,
                    priority,
                    parent_id: flag_value(args, &["--parent"]),
                    labels: flag_values(args, &["--label", "-l"]),
                    blocked_by: flag_values(args, &["--blocked-by"]),
                },
            )?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "list" => {
            let status = match flag_value(args, &["--status", "-s"]) {
                Some(raw) => Some(BeadStatus::parse(&raw)?),
                None => None,
            };
            let kind = match flag_value(args, &["--kind", "-t"]) {
                Some(raw) => Some(BeadKind::parse(&raw)?),
                None => None,
            };
            let query = flag_value(args, &["--query", "-q"]);
            let list = beads::list_beads(workspace, status, kind, query.as_deref())?;
            serde_json::to_value(list).map_err(|e| e.to_string())
        }
        "ready" => {
            let limit = flag_value(args, &["--limit", "-n"])
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(20);
            let list = beads::ready_beads(workspace, limit)?;
            serde_json::to_value(list).map_err(|e| e.to_string())
        }
        "search" => {
            let pos = positional_args(args, &["--limit", "-n"]);
            let q = pos.join(" ");
            let limit = flag_value(args, &["--limit", "-n"])
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(20);
            let hits = beads::search_fts(workspace, &q, limit)?;
            serde_json::to_value(hits).map_err(|e| e.to_string())
        }
        "show" => {
            let id = args
                .first()
                .ok_or_else(|| "Usage: vbd show <ID>".to_string())?;
            beads::show_bead(workspace, id)
        }
        "update" => {
            let pos = positional_args(
                args,
                &[
                    "--title",
                    "--desc",
                    "-d",
                    "--status",
                    "-s",
                    "-p",
                    "--priority",
                    "--parent",
                    "--label",
                    "-l",
                ],
            );
            let id = pos.first().ok_or_else(|| {
                "Usage: vbd update <ID> [--title T] [--status S] [-p N]".to_string()
            })?;
            let status = match flag_value(args, &["--status", "-s"]) {
                Some(raw) => Some(BeadStatus::parse(&raw)?),
                None => None,
            };
            let labels_vec = flag_values(args, &["--label", "-l"]);
            let labels = if labels_vec.is_empty() {
                None
            } else {
                Some(labels_vec)
            };
            let bead = beads::update_bead(
                workspace,
                id,
                UpdateBeadInput {
                    title: flag_value(args, &["--title"]),
                    description: flag_value(args, &["--desc", "-d"]),
                    status,
                    priority: flag_value(args, &["-p", "--priority"])
                        .and_then(|s| s.parse::<u8>().ok()),
                    labels,
                    parent_id: flag_value(args, &["--parent"]),
                },
            )?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "reopen" => {
            let id = args
                .first()
                .ok_or_else(|| "Usage: vbd reopen <ID>".to_string())?;
            let bead = beads::reopen_bead(workspace, id)?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "dep" => {
            let sub = args.first().map(String::as_str).unwrap_or("");
            if sub != "add" && sub != "rm" {
                return Err("Usage: vbd dep add|rm <BEAD_ID> <TARGET_ID> [--kind blocks]".into());
            }
            let rest = &args[1..];
            let pos = positional_args(rest, &["--kind", "-k"]);
            if pos.len() < 2 {
                return Err("Usage: vbd dep add|rm <BEAD_ID> <TARGET_ID> [--kind blocks]".into());
            }
            let kind_opt = match flag_value(rest, &["--kind", "-k"]) {
                Some(raw) => Some(DepKind::parse(&raw)?),
                None => None,
            };
            let bead = if sub == "rm" {
                beads::remove_dependency(workspace, &pos[0], &pos[1], kind_opt)?
            } else {
                beads::add_dependency(
                    workspace,
                    &pos[0],
                    &pos[1],
                    kind_opt.unwrap_or(DepKind::Blocks),
                )?
            };
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "convoy" => {
            let sub = args.first().map(String::as_str).unwrap_or("");
            if sub != "create" {
                return Err(
                    "Usage: vbd convoy create <TITLE> [--desc D] [-p N] [--bead ID]...".into(),
                );
            }
            let rest = &args[1..];
            let pos = positional_args(rest, &["--desc", "-d", "-p", "--priority", "--bead", "-b"]);
            let title = pos
                .first()
                .ok_or_else(|| "Usage: vbd convoy create <TITLE>".to_string())?;
            let desc = flag_value(rest, &["--desc", "-d"]).unwrap_or_default();
            let prio = flag_value(rest, &["-p", "--priority"])
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(1);
            let ids = flag_values(rest, &["--bead", "-b"]);
            beads::create_convoy(workspace, title, &desc, prio, &ids)
        }
        "mail" => {
            let sub = args.first().map(String::as_str).unwrap_or("read");
            let rest = if args.is_empty() { &[] } else { &args[1..] };
            match sub {
                "send" => {
                    let pos = positional_args(rest, &["--body", "-b", "--bead"]);
                    if pos.len() < 3 {
                        return Err(
                            "Usage: vbd mail send <FROM> <TO> <SUBJECT> [--body B] [--bead ID]"
                                .into(),
                        );
                    }
                    let msg = beads::send_mail(
                        workspace,
                        &pos[0],
                        &pos[1],
                        &pos[2],
                        &flag_value(rest, &["--body", "-b"]).unwrap_or_default(),
                        flag_value(rest, &["--bead"]).as_deref(),
                    )?;
                    serde_json::to_value(msg).map_err(|e| e.to_string())
                }
                "read" => {
                    let agent = flag_value(rest, &["--agent", "-a"]);
                    let unread_only = !has_flag(rest, &["--all"]);
                    let msgs = beads::read_mail(workspace, agent.as_deref(), unread_only)?;
                    serde_json::to_value(msgs).map_err(|e| e.to_string())
                }
                "ack" => {
                    let id = rest
                        .first()
                        .ok_or_else(|| "Usage: vbd mail ack <MAIL_ID>".to_string())?;
                    let acked = beads::ack_mail(workspace, id)?;
                    Ok(json!({ "ok": true, "id": id, "acked": acked }))
                }
                other => Err(format!(
                    "Unknown mail subcommand `{other}`. Use: send, read, ack."
                )),
            }
        }
        "agent" => {
            let sub = args.first().map(String::as_str).unwrap_or("list");
            let rest = if args.is_empty() { &[] } else { &args[1..] };
            match sub {
                "register" => {
                    let pos = positional_args(rest, &["--role", "-r"]);
                    let name = pos
                        .first()
                        .ok_or_else(|| "Usage: vbd agent register <NAME> [--role R]".to_string())?;
                    let role = flag_value(rest, &["--role", "-r"])
                        .unwrap_or_else(|| "polecat".to_string());
                    let ag = beads::register_agent(workspace, name, &role)?;
                    serde_json::to_value(ag).map_err(|e| e.to_string())
                }
                "list" => {
                    let list = beads::list_agents(workspace)?;
                    serde_json::to_value(list).map_err(|e| e.to_string())
                }
                other => Err(format!(
                    "Unknown agent subcommand `{other}`. Use: register, list."
                )),
            }
        }
        "sync" => beads::reconcile_jsonl(workspace),
        "hooks-install" => {
            let agents_md = has_flag(args, &["--agents-md"]);
            beads::install_git_hooks(workspace, agents_md)
        }
        "claim" => {
            let pos = positional_args(args, &["--agent", "-a"]);
            let id = pos
                .first()
                .ok_or_else(|| "Usage: vbd claim <ID> --agent <NAME>".to_string())?;
            let agent = flag_value(args, &["--agent", "-a"])
                .ok_or_else(|| "Missing `--agent <NAME>`.".to_string())?;
            let bead = beads::claim_bead(workspace, id, &agent)?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "release" => {
            let id = args
                .first()
                .ok_or_else(|| "Usage: vbd release <ID>".to_string())?;
            let bead = beads::release_bead(workspace, id)?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "note" => {
            if args.len() < 2 {
                return Err("Usage: vbd note <ID> <TEXT>".into());
            }
            let text = args[1..].join(" ");
            let bead = beads::add_note(workspace, &args[0], &text)?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        "close" => {
            let pos = positional_args(args, &["--summary", "-m"]);
            let id = pos
                .first()
                .ok_or_else(|| "Usage: vbd close <ID> [--summary <TEXT>] [--burn]".to_string())?;
            let summary = flag_value(args, &["--summary", "-m"]);
            let burn = has_flag(args, &["--burn"]);
            beads::close_bead(workspace, id, summary.as_deref(), burn)
        }
        "hook" => {
            let sub = args.first().map(String::as_str).unwrap_or("list");
            let rest = if args.is_empty() { &[] } else { &args[1..] };
            match sub {
                "pin" => {
                    let pos =
                        positional_args(rest, &["--role", "--branch", "--worktree", "--note"]);
                    if pos.len() < 2 {
                        return Err(
                            "Usage: vbd hook pin <AGENT> <BEAD_ID> [--role R] [--branch B] [--note N]"
                                .into(),
                        );
                    }
                    let hook = beads::pin_hook(
                        workspace,
                        &pos[0],
                        &pos[1],
                        flag_value(rest, &["--role"]).as_deref(),
                        flag_value(rest, &["--branch"]).as_deref(),
                        flag_value(rest, &["--worktree"]).as_deref(),
                        flag_value(rest, &["--note"]).as_deref(),
                    )?;
                    serde_json::to_value(hook).map_err(|e| e.to_string())
                }
                "check" => {
                    let agent = rest
                        .first()
                        .ok_or_else(|| "Usage: vbd hook check <AGENT>".to_string())?;
                    beads::check_hook(workspace, agent)
                }
                "clear" => {
                    let agent = rest
                        .first()
                        .ok_or_else(|| "Usage: vbd hook clear <AGENT>".to_string())?;
                    beads::clear_hook(workspace, agent)
                }
                "list" => {
                    let hooks = beads::list_hooks(workspace)?;
                    serde_json::to_value(hooks).map_err(|e| e.to_string())
                }
                other => Err(format!(
                    "Unknown hook subcommand `{other}`. Use: pin, check, clear, list."
                )),
            }
        }
        "mol" | "molecule" => {
            let sub = args.first().map(String::as_str).unwrap_or("");
            if sub != "pour" {
                return Err(
                    "Usage: vbd mol pour <feature-delivery|bugfix-triage|3d-asset-forge|file.json> --title <TITLE>"
                        .into(),
                );
            }
            let rest = &args[1..];
            let pos = positional_args(rest, &["--title", "-t", "-p", "--priority"]);
            let tpl_arg = pos.first().ok_or_else(|| {
                "Specify a built-in template (feature-delivery, bugfix-triage, 3d-asset-forge) or JSON file path."
                    .to_string()
            })?;
            let tpl: MoleculeTemplate = if let Some(builtin) = beads::builtin_molecule(tpl_arg) {
                builtin
            } else {
                let raw = fs::read_to_string(tpl_arg)
                    .map_err(|e| format!("Cannot read molecule template `{tpl_arg}`: {e}"))?;
                serde_json::from_str(&raw)
                    .map_err(|e| format!("Invalid molecule template JSON `{tpl_arg}`: {e}"))?
            };
            let title = flag_value(rest, &["--title", "-t"])
                .unwrap_or_else(|| format!("Molecule: {}", tpl.name));
            let priority = flag_value(rest, &["-p", "--priority"])
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(2);
            beads::pour_molecule(workspace, &tpl, &title, priority)
        }
        "remember" => {
            let pos = positional_args(args, &["--tag", "-t"]);
            if pos.len() < 2 {
                return Err("Usage: vbd remember <KEY> <FACT> [--tag <TAG>]".into());
            }
            let fact = pos[1..].join(" ");
            let entry = beads::remember(
                workspace,
                &pos[0],
                &fact,
                flag_values(args, &["--tag", "-t"]),
            )?;
            serde_json::to_value(entry).map_err(|e| e.to_string())
        }
        "recall" => {
            let q = args.first().map(String::as_str);
            let items = beads::recall(workspace, q)?;
            serde_json::to_value(items).map_err(|e| e.to_string())
        }
        "forget" => {
            let key = args
                .first()
                .ok_or_else(|| "Usage: vbd forget <KEY>".to_string())?;
            let removed = beads::forget_memory(workspace, key)?;
            Ok(json!({ "ok": true, "key": key, "removed": removed }))
        }
        "compact" => beads::compact_closed(workspace),
        "prime" => {
            let agent = flag_value(args, &["--agent", "-a"]);
            beads::prime(workspace, agent.as_deref())
        }
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            process::exit(0);
        }
        other => Err(format!("Unknown command `{other}`.\n\n{}", usage())),
    }
}

fn main() {
    if velum_code_lib::headless::tool_adapter_main() {
        return;
    }
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args.is_empty() {
        println!("{}", usage());
        return;
    }

    let mut workspace = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut json_mode = false;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--workspace" | "-w" if i + 1 < raw_args.len() => {
                workspace = PathBuf::from(&raw_args[i + 1]);
                i += 2;
            }
            "--json" => {
                json_mode = true;
                i += 1;
            }
            _ => {
                rest.push(raw_args[i].clone());
                i += 1;
            }
        }
    }

    if rest.is_empty() {
        println!("{}", usage());
        return;
    }
    let cmd = rest[0].as_str();
    let cmd_args = &rest[1..];

    match run(&workspace, cmd, cmd_args) {
        Ok(val) => {
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string(&val).unwrap_or_else(|_| "{}".into())
                );
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into())
                );
            }
        }
        Err(err) => {
            if json_mode {
                println!("{}", json!({ "ok": false, "error": err }));
            } else {
                eprintln!("error: {err}");
            }
            process::exit(1);
        }
    }
}
