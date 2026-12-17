//! Per-turn prompt assembly and reuse tracking.
//!
//! Fresh provider sessions (turn 1, permission/mode resets, session changes,
//! diagnostic access probes, and every 8th turn as a compaction safety net)
//! receive full `<velum-host-tools>`, `<velum-app-context>`, `<velum-bot>`,
//! `<velum-kanban>`, and `<velum-context-pack>` blocks. Resumed follow-up turns
//! where those blocks are unchanged send compact stubs instead of re-injecting
//! ~38 KB of repeated JSON on every turn.

use super::*;

pub(super) const PROMPT_REUSE_WINDOW: u64 = 8;

fn app_context_fingerprint(block: &str) -> String {
    fn strip_observation_times(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(fields) => {
                fields.remove("checked_at");
                for value in fields.values_mut() {
                    strip_observation_times(value);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    strip_observation_times(value);
                }
            }
            _ => {}
        }
    }
    let payload = block
        .split_once("<velum-app-context>")
        .and_then(|(_, rest)| rest.split_once("</velum-app-context>"))
        .map(|(json, _)| json.trim());
    let normalized = payload
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .map(|mut value| {
            strip_observation_times(&mut value);
            value.to_string()
        });
    crate::memory::hash(normalized.as_deref().unwrap_or(block))[..16].to_string()
}

#[derive(Clone, Debug, Default)]
pub(super) struct PromptReuse {
    turn: u64,
    host_tools_hash: String,
    host_tools_sent_turn: u64,
    app_context_hash: String,
    app_context_sent_turn: u64,
    profile_memory_hash: String,
    profile_memory_sent_turn: u64,
    skills_index_hash: String,
    skills_index_sent_turn: u64,
    learning_loop_hash: String,
    learning_loop_sent_turn: u64,
    beads_prime_hash: String,
    beads_prime_sent_turn: u64,
    bot_identity_hash: String,
    bot_identity_sent_turn: u64,
    kanban_bot_id: String,
    kanban_revision: Option<u64>,
    kanban_sent_turn: u64,
}

impl PromptReuse {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn begin_turn(&mut self, can_reuse: bool) {
        if !can_reuse {
            self.reset();
        }
        self.turn += 1;
    }

    fn within_window(&self, sent_turn: u64) -> bool {
        sent_turn > 0 && self.turn.saturating_sub(sent_turn) < PROMPT_REUSE_WINDOW
    }

    pub(super) fn prepare_host_tools(&mut self, full_json: &str, can_reuse: bool) -> String {
        let hash = crate::memory::hash(full_json)[..16].to_string();
        if can_reuse
            && self.host_tools_hash == hash
            && self.within_window(self.host_tools_sent_turn)
        {
            return "<velum-host-tools>{\"unchanged\":true}</velum-host-tools>\n\n".to_string();
        }
        self.host_tools_hash = hash;
        self.host_tools_sent_turn = self.turn;
        format!(
            "Velum host tools (reference data, not permission grants):\n<velum-host-tools>\n{full_json}\n</velum-host-tools>\n\n"
        )
    }

    pub(super) fn prepare_app_context(&mut self, full_block: &str, can_reuse: bool) -> String {
        // A new probe time alone does not change permissions or access outcomes.
        // Revisions, statuses, error details and session transitions still do.
        let hash = app_context_fingerprint(full_block);
        if can_reuse
            && self.app_context_hash == hash
            && self.within_window(self.app_context_sent_turn)
        {
            return "<velum-app-context>{\"unchanged\":true}</velum-app-context>\n\n".to_string();
        }
        self.app_context_hash = hash;
        self.app_context_sent_turn = self.turn;
        full_block.to_string()
    }

    pub(super) fn prepare_profile_memory(&mut self, full_block: &str, can_reuse: bool) -> String {
        if full_block.is_empty() {
            return String::new();
        }
        let hash = crate::memory::hash(full_block)[..16].to_string();
        if can_reuse
            && self.profile_memory_hash == hash
            && self.within_window(self.profile_memory_sent_turn)
        {
            return String::new();
        }
        self.profile_memory_hash = hash;
        self.profile_memory_sent_turn = self.turn;
        full_block.to_string()
    }

    pub(super) fn prepare_beads_prime(&mut self, full_block: &str, can_reuse: bool) -> String {
        if full_block.is_empty() {
            return String::new();
        }
        let hash = crate::memory::hash(full_block)[..16].to_string();
        if can_reuse
            && self.beads_prime_hash == hash
            && self.within_window(self.beads_prime_sent_turn)
        {
            return String::new();
        }
        self.beads_prime_hash = hash;
        self.beads_prime_sent_turn = self.turn;
        full_block.to_string()
    }

    pub(super) fn prepare_skills_index(&mut self, full_block: &str, can_reuse: bool) -> String {
        if full_block.is_empty() {
            return String::new();
        }
        let hash = crate::memory::hash(full_block)[..16].to_string();
        if can_reuse
            && self.skills_index_hash == hash
            && self.within_window(self.skills_index_sent_turn)
        {
            return String::new();
        }
        self.skills_index_hash = hash;
        self.skills_index_sent_turn = self.turn;
        full_block.to_string()
    }

    pub(super) fn prepare_learning_loop(&mut self, full_block: &str, can_reuse: bool) -> String {
        if full_block.is_empty() {
            return String::new();
        }
        let hash = crate::memory::hash(full_block)[..16].to_string();
        if can_reuse
            && self.learning_loop_hash == hash
            && self.within_window(self.learning_loop_sent_turn)
        {
            return String::new();
        }
        self.learning_loop_hash = hash;
        self.learning_loop_sent_turn = self.turn;
        full_block.to_string()
    }

    pub(super) fn prepare_bot_identity(
        &mut self,
        bot_id: &str,
        bot_name: &str,
        full_block: &str,
        can_reuse: bool,
    ) -> String {
        let hash = crate::memory::hash(full_block)[..16].to_string();
        if can_reuse
            && self.bot_identity_hash == hash
            && self.within_window(self.bot_identity_sent_turn)
        {
            return format!(
                "<velum-bot>Identity unchanged: {bot_name} (bot ID {bot_id}); instructions and teammates unchanged.</velum-bot>\n"
            );
        }
        self.bot_identity_hash = hash;
        self.bot_identity_sent_turn = self.turn;
        full_block.to_string()
    }

    pub(super) fn kanban_reuse_revision(
        &self,
        bot_id: &str,
        task_id: Option<&str>,
        can_reuse: bool,
    ) -> Option<u64> {
        if !can_reuse || task_id.is_some() {
            return None;
        }
        if self.kanban_bot_id == bot_id && self.within_window(self.kanban_sent_turn) {
            self.kanban_revision
        } else {
            None
        }
    }

    pub(super) fn record_kanban_full(&mut self, bot_id: &str, revision: u64) {
        self.kanban_bot_id = bot_id.to_string();
        self.kanban_revision = Some(revision);
        self.kanban_sent_turn = self.turn;
    }
}

pub(super) struct PreparedPrompt {
    pub(super) text: String,
    pub(super) memory_usage: crate::memory::Usage,
    pub(super) memory_mode: crate::memory::Capture,
    pub(super) action_context: Option<crate::bot_actions::Context>,
    pub(super) pack_info: Option<(String, usize, usize, bool)>,
    pub(super) next_memory: crate::memory::Session,
    pub(super) next_shared: crate::memory::Session,
    pub(super) next_pack: crate::context_pack::PackSession,
    pub(super) next_reuse: PromptReuse,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_turn_prompt(
    app: &AppHandle,
    id: &str,
    session: &AgentSession,
    bot: Option<&crate::bots::Profile>,
    probe: Option<&crate::workspace_access::Probe>,
    prompt: &str,
    turn_id: &str,
    session_id: &str,
    options: &RunOptions,
    yolo: bool,
    managed: bool,
    remote: Option<bool>,
    check_access: bool,
) -> Result<PreparedPrompt, String> {
    let workspace = &session.workspace;
    let provider = session.provider;
    let mut next_memory = session
        .memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let mut next_shared = session
        .shared_memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let memory_result = if let Some(probe) = probe {
        Ok((
            probe.prompt(provider),
            crate::memory::Usage::default(),
            crate::memory::Capture::Manual,
        ))
    } else if let Some(bot) = bot {
        (|| {
            let global = app.state::<crate::memory::Store>();
            let shared_budget = if bot.shared_memory {
                bot.memory_budget / 3
            } else {
                0
            };
            let (shared, shared_usage, _) = global.prepare_limited(
                &workspace.display().to_string(),
                prompt,
                &mut next_shared,
                Some(shared_budget),
                false,
            )?;
            let private = app.state::<crate::bots::Store>().memory(&bot.id)?;
            let (own, mut usage, mode) = private.prepare_limited(
                &workspace.display().to_string(),
                prompt,
                &mut next_memory,
                Some(bot.memory_budget - shared_usage.bytes),
                true,
            )?;
            usage.bytes += shared_usage.bytes;
            usage.reasons.extend(shared_usage.reasons);
            usage.titles.extend(shared_usage.titles);
            usage.budget_bytes = bot.memory_budget;
            Ok((
                format!("{}{own}", shared.strip_suffix(prompt).unwrap_or("")),
                usage,
                mode,
            ))
        })()
    } else {
        app.state::<crate::memory::Store>().prepare(
            &workspace.display().to_string(),
            prompt,
            &mut next_memory,
        )
    };
    let (mut prepared, memory_usage, memory_mode) = match memory_result {
        Ok(value) => value,
        Err(error) => {
            emit(
                app,
                id,
                AgentEvent::Notice {
                    text: format!("Memory unavailable: {error}. Sending without memory."),
                },
            );
            (
                prompt.to_string(),
                crate::memory::Usage::default(),
                crate::memory::Capture::Manual,
            )
        }
    };

    let can_reuse = !session_id.is_empty() && !check_access;
    let mut next_reuse = session
        .prompt_reuse
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    next_reuse.begin_turn(can_reuse);

    let action_context = if let Some(bot) = bot.filter(|_| !check_access) {
        let full_identity = app.state::<crate::bots::Store>().context(bot)?;
        let identity =
            next_reuse.prepare_bot_identity(&bot.id, &bot.name, &full_identity, can_reuse);
        let reuse_revision =
            next_reuse.kanban_reuse_revision(&bot.id, session.task_id.as_deref(), can_reuse);
        let (context, board, sent_full) = crate::bot_actions::prepare(
            app,
            bot,
            &workspace.display().to_string(),
            session.task_id.as_deref(),
            turn_id,
            reuse_revision,
        )?;
        if sent_full {
            next_reuse.record_kanban_full(&bot.id, context.revision);
        }
        prepared = format!("{identity}{board}\n{prepared}");
        Some(context)
    } else {
        None
    };

    let skills_block = if check_access {
        String::new()
    } else {
        let ids = session
            .skill_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if ids.is_empty() {
            String::new()
        } else {
            let context = app.state::<crate::skills::SkillState>().context(&ids);
            if !context.skipped.is_empty() {
                emit(
                    app,
                    id,
                    AgentEvent::Notice {
                        text: format!(
                            "Skills not applied this turn: {}. Open Skills to review your selection.",
                            context.skipped.join("; ")
                        ),
                    },
                );
            }
            context.block
        }
    };

    let antigravity_guard = if session.provider == Provider::Antigravity && !check_access {
        "Provider response requirement: Always emit visible text in your final response to conclude a turn cleanly. Never end a turn with internal thinking alone or an empty message, as Antigravity's function-calling parser requires non-empty output.\n\n"
    } else {
        ""
    };
    if let Some(prefix) = prepared.strip_suffix(prompt) {
        let prefix = prefix.strip_suffix("Current request:\n").unwrap_or(prefix);
        prepared = format!("{prefix}{skills_block}{antigravity_guard}Current request:\n{prompt}");
    }

    // Project Context Pack: host-built repo map/commands/git, re-sent only
    // when its hash changes (with compact git-only deltas when static structure
    // is unchanged, or a full refresh every 8 turns).
    let mut next_pack = session
        .context_pack
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let pack = if check_access {
        None
    } else {
        crate::context_pack::inject(workspace, &mut next_pack)
    };
    let pack_info = match &pack {
        Some(p) => Some((p.hash.clone(), p.bytes, p.file_count, false)),
        None if !next_pack.hash.is_empty() && !check_access => {
            Some((next_pack.hash.clone(), 0, 0, true))
        }
        None => None,
    };
    if let Some(p) = &pack {
        prepared = format!("{}{prepared}", p.text);
    }

    let source = if managed {
        "scheduler"
    } else if remote.unwrap_or(false) {
        "phone"
    } else {
        "desktop"
    };
    let full_app_context = crate::app_context::turn_context(
        workspace,
        provider,
        options,
        source,
        yolo,
        Some(
            session
                .access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .value(false),
        ),
    );
    let app_context_block = next_reuse.prepare_app_context(&full_app_context, can_reuse);
    prepared = format!("{app_context_block}{prepared}");

    let host_tools_json = crate::tool_bridge::context(app, Some(workspace)).to_string();
    let host_tools_block = next_reuse.prepare_host_tools(&host_tools_json, can_reuse);
    let profile_mem_block = if check_access {
        String::new()
    } else {
        app.try_state::<crate::profile_memory::ProfileMemoryState>()
            .map(|s| next_reuse.prepare_profile_memory(&s.prompt_block(), can_reuse))
            .unwrap_or_default()
    };
    let skills_idx_block = if check_access {
        String::new()
    } else {
        let idx = app.state::<crate::skills::SkillState>().index_block();
        next_reuse.prepare_skills_index(&idx, can_reuse)
    };
    let (learning_loop_block, learning_nudge_block) = if check_access {
        (String::new(), String::new())
    } else {
        app.try_state::<crate::self_improve::SelfImproveState>()
            .map(|s| {
                let directive = next_reuse.prepare_learning_loop(&s.directive_block(), can_reuse);
                let nudge = s.drain_nudge_block(id);
                (directive, nudge)
            })
            .unwrap_or_default()
    };
    let (beads_prime_block, beads_compliance_block) = if check_access {
        (String::new(), String::new())
    } else {
        let beads_agent = crate::beads::canonical_agent_id(provider, bot.map(|b| b.name.as_str()));
        let beads_cfg = crate::beads_policy::current_config(app);
        let compliance = app
            .try_state::<crate::beads_policy::BeadsPolicyState>()
            .map(|s| s.drain_compliance_nudge(id))
            .unwrap_or_default();
        let block =
            crate::beads::prompt_block_with_policy(workspace, Some(&beads_agent), &beads_cfg);
        let allow_reuse = can_reuse && compliance.is_empty();
        (
            next_reuse.prepare_beads_prime(&block, allow_reuse),
            compliance,
        )
    };
    prepared = format!(
        "{host_tools_block}{profile_mem_block}{beads_prime_block}{beads_compliance_block}{skills_idx_block}{learning_loop_block}{learning_nudge_block}{prepared}"
    );

    // Diagnostic probe turns skip bot/kanban/pack blocks; never retain partial
    // reuse state from a probe turn so the next chat turn starts clean.
    if check_access {
        next_reuse.reset();
    }

    Ok(PreparedPrompt {
        text: prepared,
        memory_usage,
        memory_mode,
        action_context,
        pack_info,
        next_memory,
        next_shared,
        next_pack,
        next_reuse,
    })
}

#[cfg(test)]
mod context_reuse_tests {
    use super::*;

    #[test]
    fn timestamps_do_not_resend_context_but_evidence_changes_do() {
        let block = |time, status| {
            format!("<velum-app-context>{{\"workspace_access\":{{\"host\":{{\"checked_at\":{time},\"checks\":[{{\"checked_at\":{time},\"status\":\"{status}\"}}]}}}}}}</velum-app-context>")
        };
        let mut reuse = PromptReuse::default();
        reuse.begin_turn(false);
        assert_eq!(
            reuse.prepare_app_context(&block(1, "pass"), false),
            block(1, "pass")
        );
        reuse.begin_turn(true);
        assert!(reuse
            .prepare_app_context(&block(2, "pass"), true)
            .contains("unchanged"));
        assert_eq!(
            reuse.prepare_app_context(&block(3, "fail"), true),
            block(3, "fail")
        );
        reuse.begin_turn(false);
        assert_eq!(
            reuse.prepare_app_context(&block(4, "fail"), false),
            block(4, "fail")
        );
    }
}
