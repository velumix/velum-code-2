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
