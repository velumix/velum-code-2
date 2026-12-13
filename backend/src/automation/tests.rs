use super::*;
#[test]
fn concurrent_slots_respect_global_cap() {
    assert_eq!(concurrent_slots(0), MAX_CONCURRENT_RUNS);
    assert_eq!(concurrent_slots(MAX_CONCURRENT_RUNS - 1), 1);
    assert_eq!(concurrent_slots(MAX_CONCURRENT_RUNS), 0);
    assert_eq!(concurrent_slots(MAX_CONCURRENT_RUNS + 5), 0);
}
#[test]
fn cron_respects_timezones_dst_and_strict_five_fields() {
    let timestamp = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp() as u64;
    assert_eq!(
        next_due(
            "0 9 * * *",
            "America/Los_Angeles",
            timestamp("2026-03-07T18:00:00Z")
        )
        .unwrap(),
        timestamp("2026-03-08T16:00:00Z")
    );
    assert_eq!(
        next_due(
            "0 9 * * *",
            "America/Los_Angeles",
            timestamp("2026-10-31T17:00:00Z")
        )
        .unwrap(),
        timestamp("2026-11-01T17:00:00Z")
    );
    assert_eq!(
        next_due("*/15 * * * *", "UTC", timestamp("2026-09-27T01:00:00Z")).unwrap(),
        timestamp("2026-09-27T01:15:00Z")
    );
    for cron in ["* * * * * *", "99 * * * *", "@every 2m"] {
        assert!(next_due(cron, "UTC", now()).is_err());
    }
    assert!(next_due("* * * * *", "unknown", now()).is_err());
}
#[test]
fn daily_cap_uses_local_day_and_midnight() {
    let timestamp = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp() as u64;
    // 2026-03-08T04:00Z is still Mar 7 in Los Angeles.
    assert_eq!(
        local_day(timestamp("2026-03-08T04:00:00Z"), "America/Los_Angeles"),
        local_day(timestamp("2026-03-07T12:00:00Z"), "UTC")
    );
    assert_eq!(
        next_local_midnight(timestamp("2026-03-07T18:00:00Z"), "America/Los_Angeles"),
        timestamp("2026-03-08T08:00:00Z")
    );
    assert!(!review_wait_expired(MAX_REVIEW_WAIT_SECS));
    assert!(review_wait_expired(MAX_REVIEW_WAIT_SECS + 1));
}
#[test]
fn priority_ages_with_overdue_time() {
    assert_eq!(effective_priority("low", 1000, 1000), 2);
    assert_eq!(effective_priority("low", 1000, 1000 + 86400), 1);
    assert_eq!(effective_priority("low", 1000, 1000 + 3 * 86400), 0);
    assert_eq!(effective_priority("high", 1000, 1000 + 10 * 86400), 0);
    assert_eq!(effective_priority("normal", 1000, 1000), 1);
}
#[test]
fn bot_removal_pauses_jobs_and_deleted_workspace_purges_them() {
    fn job(id: &str, workspace: &str, bot_id: &str) -> Job {
        Job {
            id: id.into(),
            workspace: workspace.into(),
            card_id: format!("card-{id}"),
            title: "Task".into(),
            blocked_by: vec![],
            due_date: None,
            priority: "normal".into(),
            assignment: Assignment {
                bot_id: bot_id.into(),
                cron: "0 9 * * *".into(),
                timezone: "UTC".into(),
                automatic: true,
            },
            next_run: 0,
            paused: false,
            status: "scheduled".into(),
            last_error: String::new(),
            failures: 0,
            chain: 0,
            handoff: String::new(),
            day: 0,
            day_runs: 0,
        }
    }
    let dir = std::env::temp_dir().join(format!("velum-auto-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::load(dir.join("automation.json"));
    store
        .edit(|s| {
            s.jobs.push(job("a", "ws-one", "bot-1"));
            s.jobs.push(job("b", "ws-two", "bot-2"));
            Ok(())
        })
        .unwrap();
    assert_eq!(store.pause_for_bot("bot-1").unwrap(), 1);
    let view = store.view();
    let a = view.snapshot.jobs.iter().find(|j| j.id == "a").unwrap();
    assert!(a.paused && a.status == "blocked" && !a.last_error.is_empty());
    assert_eq!(store.purge_workspace("ws-two").unwrap(), 1);
    assert_eq!(store.view().snapshot.jobs.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn prune_run_history_never_evicts_running_runs() {
    fn run(id: &str, status: &str) -> Run {
        Run {
            workspace: String::new(),
            id: id.into(),
            job_id: "job".into(),
            session_id: format!("s-{id}"),
            bot_id: "bot".into(),
            bot_name: "Bot".into(),
            provider: crate::providers::Provider::default(),
            options: crate::provider_models::RunOptions::default(),
            task: "Task".into(),
            handoff: String::new(),
            started_at: 0,
            finished_at: if status == "running" { None } else { Some(1) },
            status: status.into(),
            output: String::new(),
            detail: String::new(),
            stop_requested: false,
            max_minutes: 30,
            input_tokens: None,
            output_tokens: None,
        }
    }
    let mut runs: Vec<Run> = (0..100).map(|i| run(&i.to_string(), "completed")).collect();
    runs[0] = run("oldest", "running");
    prune_run_history(&mut runs);
    assert_eq!(runs.len(), 99);
    assert!(runs
        .iter()
        .any(|r| r.id == "oldest" && r.status == "running"));
    let mut all_running: Vec<Run> = (0..100).map(|i| run(&i.to_string(), "running")).collect();
    prune_run_history(&mut all_running);
    assert_eq!(all_running.len(), 100);
}
