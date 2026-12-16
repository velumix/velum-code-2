//! End-to-end backend contract and scenario suite powered by `velum-testkit`.
//!
//! Run directly via:
//!   cargo test-sys --tier contracts
//!   cargo test -p velum-code --test contracts

use serde_json::json;
use velum_code_lib::beads::{self, BeadKind, CreateBeadInput, DepKind};
use velum_code_lib::convoy_runner;
use velum_code_lib::worktrees;
use velum_testkit::{assert_beads_store_invariants, assert_json_subset, ProcessProbe, Scenario};

#[test]
fn beads_lifecycle_and_gupp_invariants() {
    let mut sc = Scenario::new("beads_lifecycle_and_gupp_invariants", "contracts");

    sc.step("init_store", |env| {
        let out = beads::init(env.workspace(), Some("ct"))?;
        assert_json_subset(&out, &json!({ "ok": true, "prefix": "ct", "count": 0 }))?;
        assert_beads_store_invariants(env.workspace())?;
        Ok::<_, String>(())
    });

    let (b1_id, b2_id) = sc.step("create_blocked_graph_and_reject_cycle", |env| {
        let b1 = beads::create_bead(
            env.workspace(),
            CreateBeadInput {
                title: "Design contract harness".into(),
                description: "Core fixture and invariant checks".into(),
                kind: BeadKind::Feature,
                priority: 1,
                parent_id: None,
                labels: vec!["testing".into()],
                blocked_by: vec![],
            },
        )?;
        let b2 = beads::create_bead(
            env.workspace(),
            CreateBeadInput {
                title: "Wire CI reporting".into(),
                description: "Publish tier report".into(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec!["ci".into()],
                blocked_by: vec![b1.id.clone()],
            },
        )?;

        // Adding a reverse blocking edge must fail cycle detection.
        if beads::add_dependency(env.workspace(), &b1.id, &b2.id, DepKind::Blocks).is_ok() {
            return Err("expected DFS cycle detection to reject cyclic blocking dependency".into());
        }

        let ready = beads::ready_beads(env.workspace(), 10)?;
        if ready.len() != 1 || ready[0].id != b1.id {
            return Err(format!(
                "expected only {} to be ready, got {:?}",
                b1.id,
                ready.iter().map(|b| &b.id).collect::<Vec<_>>()
            ));
        }
        assert_beads_store_invariants(env.workspace())?;
        Ok::<_, String>((b1.id, b2.id))
    });

    sc.step("claim_pin_mail_and_prime_consistency", |env| {
        beads::claim_bead(env.workspace(), &b1_id, "antigravity")?;
        beads::pin_hook(
            env.workspace(),
            "antigravity",
            &b1_id,
            Some("polecat"),
            Some("feat/test-system"),
            None,
            Some("verify GUPP hook"),
        )?;
        beads::send_mail(
            env.workspace(),
            "coordinator",
            "antigravity",
            "Start harness",
            "Verify invariants on every transition.",
            Some(&b1_id),
        )?;
        beads::remember(
            env.workspace(),
            "testkit-rule",
            "Always assert store invariants after transitions",
            vec!["testing".into()],
        )?;

        let primed = beads::prime(env.workspace(), Some("antigravity"))?;
        assert_json_subset(
            &primed,
            &json!({
                "ok": true,
                "initialized": true,
                "agent": "antigravity",
                "counts": {
                    "total": 2,
                    "open": 1,
                    "in_progress": 1,
                    "closed": 0,
                    "hooks": 1,
                    "memories": 1,
                    "unread_mail": 1
                },
                "active_hook": {
                    "bead": { "id": b1_id }
                }
            }),
        )?;

        let recalled = beads::recall_filtered(env.workspace(), Some("testkit-rule"), None)?;
        if recalled.len() != 1 {
            return Err(format!(
                "expected 1 recalled memory, got {}",
                recalled.len()
            ));
        }
        let summary = assert_beads_store_invariants(env.workspace())?;
        if summary.hooks != 1 || summary.memories != 1 {
            return Err(format!("unexpected store summary: {summary:?}"));
        }
        Ok::<_, String>(())
    });

    sc.step(
        "close_unblocks_downstream_and_clears_hook_and_roster",
        |env| {
            beads::close_bead(env.workspace(), &b1_id, Some("Completed step 1"), false)?;
            let summary = assert_beads_store_invariants(env.workspace())?;
            if summary.hooks != 0 || summary.closed_beads != 1 {
                return Err(format!(
                    "hook/close state mismatch after close: {summary:?}"
                ));
            }
            let ready = beads::ready_beads(env.workspace(), 10)?;
            if ready.len() != 1 || ready[0].id != b2_id {
                return Err(format!(
                    "expected downstream bead {b2_id} to unblock, got {:?}",
                    ready.iter().map(|b| &b.id).collect::<Vec<_>>()
                ));
            }

            // Pin without claiming, then close regular task with burn=true: non-wisps
            // must remain archived as closed while hooks/roster still clear cleanly.
            beads::pin_hook(
                env.workspace(),
                "reviewer",
                &b2_id,
                Some("reviewer"),
                None,
                None,
                None,
            )?;
            assert_beads_store_invariants(env.workspace())?;
            beads::close_bead(env.workspace(), &b2_id, Some("Closed task"), true)?;
            let after_task_close = assert_beads_store_invariants(env.workspace())?;
            if after_task_close.hooks != 0
                || after_task_close.total_beads != 2
                || after_task_close.closed_beads != 2
            {
                return Err(format!(
                    "non-wisp close with burn=true should archive cleanly: {after_task_close:?}"
                ));
            }

            // Ephemeral wisp pinned without claiming must burn on close and clear hook/roster.
            let wisp = beads::create_bead(
                env.workspace(),
                CreateBeadInput {
                    title: "Ephemeral verification wisp".into(),
                    description: String::new(),
                    kind: BeadKind::Wisp,
                    priority: 3,
                    parent_id: None,
                    labels: vec![],
                    blocked_by: vec![],
                },
            )?;
            beads::pin_hook(
                env.workspace(),
                "reviewer",
                &wisp.id,
                Some("reviewer"),
                None,
                None,
                None,
            )?;
            let burned = beads::close_bead(env.workspace(), &wisp.id, Some("Burned wisp"), true)?;
            assert_json_subset(&burned, &json!({ "ok": true, "burned": true }))?;
            let after_burn = assert_beads_store_invariants(env.workspace())?;
            if after_burn.hooks != 0 || after_burn.total_beads != 2 {
                return Err(format!(
                    "post-wisp-burn invariants unexpected: {after_burn:?}"
                ));
            }
            Ok::<_, String>(())
        },
    );

    sc.step("reopen_restores_open_state", |env| {
        let reopened = beads::reopen_bead(env.workspace(), &b1_id)?;
        if reopened.id != b1_id {
            return Err("reopened bead id mismatch".into());
        }
        let summary = assert_beads_store_invariants(env.workspace())?;
        if summary.open_beads != 1 || summary.closed_beads != 1 {
            return Err(format!("unexpected summary after reopen: {summary:?}"));
        }
        Ok::<_, String>(())
    });

    sc.finish();
}

#[test]
fn molecule_convoy_and_dag_waves_contract() {
    let mut sc = Scenario::new("molecule_convoy_and_dag_waves_contract", "contracts");

    sc.step("init_and_pour_molecule", |env| {
        beads::init(env.workspace(), Some("wv"))?;
        let template = beads::builtin_molecule("feature-delivery")
            .ok_or_else(|| "missing builtin feature-delivery molecule".to_owned())?;
        let poured = beads::pour_molecule(env.workspace(), &template, "Test System Delivery", 1)?;
        assert_json_subset(&poured, &json!({ "ok": true }))?;
        assert_beads_store_invariants(env.workspace())?;
        Ok::<_, String>(())
    });

    let (convoy_id, w1_a, w1_b, w2_c) = sc.step("create_diamond_convoy", |env| {
        let a = beads::create_bead(
            env.workspace(),
            CreateBeadInput {
                title: "Wave 1 Task A".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )?;
        let b = beads::create_bead(
            env.workspace(),
            CreateBeadInput {
                title: "Wave 1 Task B".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )?;
        let c = beads::create_bead(
            env.workspace(),
            CreateBeadInput {
                title: "Wave 2 Join Task C".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![a.id.clone(), b.id.clone()],
            },
        )?;
        let convoy = beads::create_convoy(
            env.workspace(),
            "Diamond Wave Convoy",
            "Two parallel roots unlocking one join task",
            1,
            &[a.id.clone(), b.id.clone(), c.id.clone()],
        )?;
        let cid = convoy
            .get("convoy")
            .and_then(|v| v.get("id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("missing convoy.id in {convoy}"))?
            .to_owned();
        Ok::<_, String>((cid, a.id, b.id, c.id))
    });

    sc.step("verify_topological_waves_and_progression", |env| {
        let waves = convoy_runner::dag_waves_for_workspace(env.workspace(), Some(&convoy_id))?;
        if waves.len() != 2 {
            return Err(format!("expected 2 DAG waves, got {}", waves.len()));
        }
        let wave1_ids: Vec<&str> = waves[0].nodes.iter().map(|n| n.id.as_str()).collect();
        let wave2_ids: Vec<&str> = waves[1].nodes.iter().map(|n| n.id.as_str()).collect();
        if !wave1_ids.contains(&w1_a.as_str()) || !wave1_ids.contains(&w1_b.as_str()) {
            return Err(format!("wave 1 missing parallel tasks: {wave1_ids:?}"));
        }
        if wave2_ids != vec![w2_c.as_str()] {
            return Err(format!(
                "wave 2 should contain only join task: {wave2_ids:?}"
            ));
        }

        // Closing wave 1 preserves full DAG history while marking wave 1 closed
        // and unlocking wave 2 join task in the ready queue.
        beads::close_bead(env.workspace(), &w1_a, Some("done A"), false)?;
        beads::close_bead(env.workspace(), &w1_b, Some("done B"), false)?;
        let next_waves = convoy_runner::dag_waves_for_workspace(env.workspace(), Some(&convoy_id))?;
        if next_waves.len() != 2
            || !next_waves[0].nodes.iter().all(|n| n.status == "closed")
            || next_waves[1].nodes.len() != 1
            || next_waves[1].nodes[0].id != w2_c
            || next_waves[1].nodes[0].status != "open"
        {
            return Err(format!(
                "expected wave 1 closed and join task {w2_c} open in wave 2, got {next_waves:?}"
            ));
        }
        let ready = beads::ready_beads(env.workspace(), 20)?;
        if !ready.iter().any(|b| b.id == w2_c) {
            return Err(format!(
                "expected join task {w2_c} to unlock in ready queue"
            ));
        }
        assert_beads_store_invariants(env.workspace())?;
        Ok::<_, String>(())
    });

    sc.finish();
}

#[test]
fn git_worktrees_and_shared_beads_root_contract() {
    let mut sc = Scenario::new("git_worktrees_and_shared_beads_root_contract", "contracts");

    let repo = sc.step("init_git_and_beads", |env| {
        let repo = env.init_git();
        beads::init(env.workspace(), Some("wt"))?;
        Ok::<_, String>(repo)
    });

    let wt_path = sc.step("create_linked_worktree_and_verify_common_root", |env| {
        let target = env.root().join("wt-worker-1");
        let wt = worktrees::add_worktree(
            env.workspace(),
            &target,
            "velum/bead-wt-demo",
            Some("HEAD"),
            true,
        )?;
        if wt.branch.as_deref() != Some("velum/bead-wt-demo") {
            return Err(format!("unexpected worktree branch: {:?}", wt.branch));
        }

        let resolved = worktrees::resolve_git_common_root(&target).ok_or_else(|| {
            "expected resolve_git_common_root to return Some(main_root)".to_owned()
        })?;
        let expected = std::fs::canonicalize(env.workspace())
            .unwrap_or_else(|_| env.workspace().to_path_buf());
        let actual = std::fs::canonicalize(&resolved).unwrap_or(resolved);
        if actual != expected {
            return Err(format!(
                "expected common root {}, got {}",
                expected.display(),
                actual.display()
            ));
        }
        Ok::<_, String>(target)
    });

    sc.step("refuse_main_removal_and_clean_linked_worktree", |env| {
        if worktrees::remove_worktree(env.workspace(), env.workspace(), true).is_ok() {
            return Err("removing primary worktree must be rejected".into());
        }
        worktrees::remove_worktree(env.workspace(), &wt_path, true)?;
        let _ = worktrees::prune_worktrees(env.workspace())?;
        let remaining = worktrees::list_worktrees(env.workspace())?;
        if remaining.len() != 1 || !remaining[0].is_main {
            return Err(format!(
                "expected only main worktree remaining: {remaining:?}"
            ));
        }
        if !repo.is_clean() {
            // `.beads/` is untracked until committed, which is expected; check git command succeeded.
            let _ = repo.must_run(&["status", "--short"]);
        }
        Ok::<_, String>(())
    });

    sc.finish();
}

#[test]
fn vbd_cli_blackbox_json_contract() {
    let mut sc = Scenario::new("vbd_cli_blackbox_json_contract", "contracts");
    let vbd_bin = env!("CARGO_BIN_EXE_vbd");

    sc.step("cli_init_and_create", |env| {
        let probe = ProcessProbe::new(vbd_bin, env);
        let init = probe.run(&["--json", "init", "--prefix", "cli"])?;
        init.assert_success()?;
        assert_json_subset(&init.json()?, &json!({ "ok": true, "prefix": "cli" }))?;

        let created = probe.run(&[
            "--json",
            "create",
            "Verify black-box vbd contract",
            "-t",
            "task",
            "-p",
            "1",
        ])?;
        created.assert_success()?;
        let val = created.json()?;
        let id = val
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("vbd create missing id: {val}"))?
            .to_owned();

        let claim = probe.run(&["--json", "claim", &id, "--agent", "antigravity"])?;
        claim.assert_success()?;

        let pin = probe.run(&[
            "--json",
            "hook",
            "pin",
            "antigravity",
            &id,
            "--role",
            "polecat",
        ])?;
        pin.assert_success()?;

        let mem = probe.run(&[
            "--json",
            "remember",
            "cli-contract",
            "vbd emits strict JSON under --json",
        ])?;
        mem.assert_success()?;

        let prime = probe.run(&["--json", "prime", "--agent", "antigravity"])?;
        prime.assert_success()?;
        assert_json_subset(
            &prime.json()?,
            &json!({
                "ok": true,
                "agent": "antigravity",
                "counts": {
                    "total": 1,
                    "in_progress": 1,
                    "hooks": 1,
                    "memories": 1
                }
            }),
        )?;

        let close = probe.run(&["--json", "close", &id, "--summary", "Verified CLI"])?;
        close.assert_success()?;

        let summary = assert_beads_store_invariants(env.workspace())?;
        if summary.closed_beads != 1 || summary.hooks != 0 || summary.memories != 1 {
            return Err(format!("unexpected post-CLI store state: {summary:?}"));
        }
        Ok::<_, String>(())
    });

    sc.finish();
}
