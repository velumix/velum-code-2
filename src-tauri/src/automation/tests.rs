use super::*;
#[test]
fn permission_wait_does_not_consume_scheduled_execution_time() {
    assert!(!execution_limit_reached(100_000, 100, 0, true, 1));
    assert!(!execution_limit_reached(3_760, 100, 3_600, false, 1));
    assert!(execution_limit_reached(3_761, 100, 3_600, false, 1));
    assert!(!execution_limit_reached(50, 100, 3_600, false, 1));
}
fn temp() -> PathBuf {
    let root = std::env::temp_dir().join(format!("velum-schedule-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    root
}
fn card() -> kanban::Card {
    kanban::Card {
        id: uuid::Uuid::new_v4().to_string(),
        title: "Review a change".into(),
        description: String::new(),
        column: "backlog".into(),
        priority: "normal".into(),
        assignment: Some(Assignment {
            bot_id: uuid::Uuid::new_v4().to_string(),
            cron: "*/15 * * * *".into(),
            timezone: "UTC".into(),
            automatic: true,
        }),
        last_summary: String::new(),
        last_run: None,
        ..Default::default()
    }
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
fn assignment_creates_one_job_preserves_pause_and_finishes_with_the_board() {
    let root = temp();
    let store = Store::load(root.join("automation.json"));
    let workspace = root.display().to_string();
    let mut board = kanban::Board {
        trash: vec![],
        revision: 1,
        cards: vec![card()],
    };
    store.sync(&workspace, &board).unwrap();
    let original = fs::read(&store.path).unwrap();
    store.sync(&workspace, &board).unwrap();
    assert_eq!(fs::read(&store.path).unwrap(), original);
    assert_eq!(store.view().snapshot.jobs.len(), 1);
    store
        .edit(|s| {
            s.jobs[0].paused = true;
            Ok(())
        })
        .unwrap();
    board.cards[0].title = "Renamed task".into();
    store.sync(&workspace, &board).unwrap();
    assert!(store.view().snapshot.jobs[0].paused);
    board.cards[0].column = "review".into();
    store.sync(&workspace, &board).unwrap();
    assert_eq!(store.view().snapshot.jobs[0].status, "complete");
    board.cards[0].column = "progress".into();
    board.cards[0].assignment.as_mut().unwrap().automatic = false;
    store.sync(&workspace, &board).unwrap();
    let s = store.view().snapshot;
    assert!(!s.jobs[0].paused);
    assert_eq!(s.jobs[0].status, "approval");
    board.cards[0].assignment = None;
    store.sync(&workspace, &board).unwrap();
    assert!(store.view().snapshot.jobs.is_empty());
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn crash_recovery_pauses_without_replaying_and_corruption_is_preserved() {
    let root = temp();
    let file = root.join("automation.json");
    let store = Store::load(file.clone());
    store
        .sync(
            &root.display().to_string(),
            &kanban::Board {
                trash: vec![],
                revision: 0,
                cards: vec![card()],
            },
        )
        .unwrap();
    store
        .edit(|s| {
            let job = &mut s.jobs[0];
            job.status = "running".into();
            s.runs.push(Run {
                workspace: job.workspace.clone(),
                id: "run".into(),
                job_id: job.id.clone(),
                session_id: "bot-run-test".into(),
                bot_id: job.assignment.bot_id.clone(),
                bot_name: "Grokbot".into(),
                provider: Provider::Muse,
                options: RunOptions::default(),
                task: job.title.clone(),
                handoff: String::new(),
                started_at: now(),
                finished_at: None,
                status: "running".into(),
                output: String::new(),
                detail: String::new(),
                max_minutes: 20,
                input_tokens: None,
                output_tokens: None,
            });
            Ok(())
        })
        .unwrap();
    let recovered = Store::load(file.clone()).view().snapshot;
    assert!(recovered.jobs[0].paused);
    assert_eq!(recovered.runs[0].status, "interrupted");
    assert!(recovered.runs[0].finished_at.is_some());
    fs::write(&file, "broken original").unwrap();
    let corrupt = Store::load(file.clone());
    assert!(!corrupt.view().snapshot.enabled);
    assert!(corrupt.view().warning.unwrap().contains("preserved"));
    corrupt.edit(|_| Ok(())).unwrap();
    assert!(fs::read_dir(&root).unwrap().flatten().any(|f| f
        .file_name()
        .to_string_lossy()
        .contains("corrupt-")
        && fs::read_to_string(f.path()).unwrap() == "broken original"));
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn failed_checkpoints_cannot_change_live_state() {
    let root = temp();
    let store = Store::load(root.join("automation.json"));
    fs::create_dir(&store.path).unwrap();
    assert!(store
        .edit(|s| {
            s.enabled = false;
            Ok(())
        })
        .is_err());
    assert!(store.view().snapshot.enabled);
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn prerequisites_wait_until_done_and_never_clear_a_manual_pause() {
    let root = temp();
    let store = Store::load(root.join("automation.json"));
    let workspace = root.to_str().unwrap();
    let mut prerequisite = card();
    prerequisite.assignment = None;
    let mut dependent = card();
    dependent.dependencies.push(prerequisite.id.clone());
    dependent.due_date = Some("2027-01-01".into());
    dependent.priority = "high".into();
    let mut board = kanban::Board {
        cards: vec![prerequisite, dependent],
        ..Default::default()
    };
    store.sync(workspace, &board).unwrap();
    let job = store.view().snapshot.jobs.remove(0);
    assert_eq!(job.status, "waiting");
    assert_eq!(job.blocked_by.len(), 1);
    assert_eq!(job.priority, "high");
    assert_eq!(job.due_date.as_deref(), Some("2027-01-01"));
    board.cards[0].column = "review".into();
    store.sync(workspace, &board).unwrap();
    assert_eq!(
        store.view().snapshot.jobs[0].status,
        "waiting",
        "Review is not Done"
    );
    store
        .edit(|s| {
            s.jobs[0].paused = true;
            Ok(())
        })
        .unwrap();
    board.cards[0].column = "done".into();
    store.sync(workspace, &board).unwrap();
    let job = store.view().snapshot.jobs.remove(0);
    assert_eq!(job.status, "scheduled");
    assert!(job.blocked_by.is_empty());
    assert!(job.paused);
    board.cards[0].column = "backlog".into();
    store.sync(workspace, &board).unwrap();
    assert_eq!(store.view().snapshot.jobs[0].status, "waiting");
    board.cards.remove(0);
    store.sync(workspace, &board).unwrap();
    let job = store.view().snapshot.jobs.remove(0);
    assert!(job.blocked_by[0].contains("Deleted prerequisite"));
    assert!(job.paused);
    board.cards[0].dependencies.clear();
    board.cards[0].assignment.as_mut().unwrap().automatic = false;
    store.sync(workspace, &board).unwrap();
    assert_eq!(store.view().snapshot.jobs[0].status, "approval");
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn transient_start_errors_are_distinguished_from_config_blockers() {
    assert!(is_transient_start_error(
        "Another turn is working in this workspace. Try again when it finishes."
    ));
    assert!(is_transient_start_error(
        "Another scheduled run is already active."
    ));
    assert!(is_transient_start_error(
        "Close the continued terminal in this project before starting scheduled work."
    ));
    assert!(is_transient_start_error(
        "Velum is preparing an app update. Try again when it opens."
    ));
    assert!(!is_transient_start_error(
        "Neon is disabled. Enable the bot before running its tasks."
    ));
    assert!(!is_transient_start_error(
        "Choose a model for Neon before scheduling work."
    ));
}
