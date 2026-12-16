//! Coalescing correctness, incremental Markdown/diff parsing, and synthetic
//! 500 tokens/sec + 2,500-line diff frame-budget verification (< 8.3 ms / frame).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use agent_core::{
    AgentEvent, ProviderKind, ProviderRegistry, StopReason, ToolCallId, TurnId, UnifiedDiff,
};
use agent_ui_gpui::{
    parse_unified_diff_lines, AgentSessionModel, BatchAction, ConversationItem, DeltaBatcher,
    DiffLineKind, IncrementalMarkdown, MarkdownSegment, ToolCardStatus, DEFAULT_COALESCE_INTERVAL,
};
use serde_json::json;

#[test]
fn delta_batcher_coalesces_tokens_and_flushes_immediately_on_discrete_events() {
    let mut batcher = DeltaBatcher::new(DEFAULT_COALESCE_INTERVAL);
    let tid = TurnId::from("turn-1");

    assert_eq!(
        batcher.push(AgentEvent::MessageDelta {
            turn_id: tid.clone(),
            text: "Hello".into()
        }),
        BatchAction::Buffered
    );
    assert_eq!(
        batcher.push(AgentEvent::MessageDelta {
            turn_id: tid.clone(),
            text: " world".into()
        }),
        BatchAction::Buffered
    );
    assert!(batcher.has_pending());
    assert_eq!(batcher.raw_deltas_received(), 2);

    // Discrete tool request must flush buffered text FIRST in strict causal order.
    let action = batcher.push(AgentEvent::ToolCallRequested {
        turn_id: tid.clone(),
        call_id: ToolCallId::from("c1"),
        tool_name: "edit_file".into(),
        arguments: json!({"path": "src/lib.rs"}),
        requires_approval: true,
        preview_diff: None,
    });
    match action {
        BatchAction::FlushImmediate(events) => {
            assert_eq!(events.len(), 2);
            assert!(
                matches!(&events[0], AgentEvent::MessageDelta { text, .. } if text == "Hello world")
            );
            assert!(matches!(
                &events[1],
                AgentEvent::ToolCallRequested {
                    requires_approval: true,
                    ..
                }
            ));
        }
        other => panic!("expected FlushImmediate, got {other:?}"),
    }
    assert!(!batcher.has_pending());
}

#[test]
fn incremental_markdown_freezes_completed_paragraphs_and_code_fences() {
    let mut md = IncrementalMarkdown::new();
    for chunk in [
        "First paragraph.\n\n",
        "```rust\n",
        "fn main() {\n",
        "    println!(\"hi\");\n",
        "}\n",
        "```\n",
        "Trailing line still streaming",
    ] {
        md.push_delta(chunk);
    }

    assert_eq!(md.completed_segments().len(), 2);
    assert_eq!(
        *md.completed_segments()[0],
        MarkdownSegment::Prose("First paragraph.".into())
    );
    assert!(matches!(
        &*md.completed_segments()[1],
        MarkdownSegment::CodeFence {
            language,
            closed: true,
            ..
        } if language == "rust"
    ));
    assert_eq!(
        md.trailing_segment(),
        Some(&MarkdownSegment::Prose(
            "Trailing line still streaming".into()
        ))
    );

    md.finish();
    assert!(md.trailing_segment().is_none());
    assert_eq!(md.completed_segments().len(), 3);
}

#[test]
fn synthetic_500_tokens_per_sec_and_large_diff_stay_under_8_3ms_frame_budget() {
    let registry = ProviderRegistry::new();
    let mut model = AgentSessionModel::new(registry, ProviderKind::CodexCli, None);
    let tid = TurnId::from("bench-turn");
    model.push_event_headless(AgentEvent::TurnStarted {
        turn_id: tid.clone(),
    });

    // Simulate 1 second of 500 tokens/sec split into 60 frames (~8-9 tokens per 16 ms frame),
    // including mixed prose paragraphs and Rust code fences.
    let total_tokens = 500usize;
    let tokens_per_frame = 8usize;
    let mut frame_times: Vec<Duration> = Vec::new();
    let mut expected_text = String::new();

    for i in 0..total_tokens {
        let token = if i % 40 == 0 && i > 0 {
            "\n\n".to_owned()
        } else if i % 40 == 10 {
            "```rust\n".to_owned()
        } else if i % 40 == 25 {
            "```\n".to_owned()
        } else {
            format!("tok{i} ")
        };
        expected_text.push_str(&token);
        let _ = model.push_event_headless(AgentEvent::MessageDelta {
            turn_id: tid.clone(),
            text: token,
        });
        if (i + 1) % tokens_per_frame == 0 || i + 1 == total_tokens {
            frame_times.push(model.flush_headless());
        }
    }

    // Also attach a >2,500-line unified diff tool call to stress diff parsing.
    let mut big_patch = String::from("--- a/src/big.rs\n+++ b/src/big.rs\n@@ -1,1250 +1,1250 @@\n");
    for line_no in 0..1250 {
        big_patch.push_str(&format!("-let old_{line_no} = {line_no};\n"));
        big_patch.push_str(&format!("+let new_{line_no} = {};\n", line_no + 1));
    }
    let diff_start = Instant::now();
    let parsed_lines = parse_unified_diff_lines(&big_patch, 2_600);
    let diff_parse_elapsed = diff_start.elapsed();
    assert!(parsed_lines.len() >= 2500);
    assert_eq!(parsed_lines[0].kind, DiffLineKind::FileHeader);
    assert_eq!(parsed_lines[2].kind, DiffLineKind::HunkHeader);
    assert_eq!(parsed_lines[3].kind, DiffLineKind::Removed);
    assert_eq!(parsed_lines[4].kind, DiffLineKind::Added);

    model.push_event_headless(AgentEvent::ToolCallRequested {
        turn_id: tid.clone(),
        call_id: ToolCallId::from("big-diff"),
        tool_name: "apply_patch".into(),
        arguments: json!({"path": "src/big.rs"}),
        requires_approval: true,
        preview_diff: Some(UnifiedDiff {
            path: PathBuf::from("src/big.rs"),
            patch: big_patch,
        }),
    });
    assert_eq!(
        model.pending_approval_call_id(),
        Some(ToolCallId::from("big-diff"))
    );

    model.push_event_headless(AgentEvent::ToolCallCompleted {
        turn_id: tid.clone(),
        call_id: ToolCallId::from("big-diff"),
        success: true,
        output: json!({"ok": true}),
    });
    model.push_event_headless(AgentEvent::TurnCompleted {
        turn_id: tid,
        stop_reason: StopReason::EndTurn,
    });

    // Verify lossless coalesced content and strict frame budget (< 8.3 ms = 8,300 us).
    let assistant_raw = model.items().iter().find_map(|it| match it {
        ConversationItem::Assistant { markdown, .. } => Some(markdown.raw()),
        _ => None,
    });
    assert_eq!(assistant_raw, Some(expected_text.as_str()));
    assert!(!model.is_busy());
    assert!(matches!(
        model
            .items()
            .iter()
            .find(|it| matches!(it, ConversationItem::Tool { .. })),
        Some(ConversationItem::Tool {
            status: ToolCardStatus::Completed { success: true },
            ..
        })
    ));

    let max_frame = frame_times.into_iter().max().unwrap_or(Duration::ZERO);
    let budget = Duration::from_micros(8_300);
    assert!(
        max_frame < budget,
        "max frame flush {max_frame:?} exceeded 120Hz budget {budget:?}"
    );
    assert!(
        diff_parse_elapsed < Duration::from_millis(50),
        "2500-line diff parse took {diff_parse_elapsed:?}"
    );
    // Coalescing must drastically reduce flush count vs raw 500 token events.
    assert!(model.performance().raw_deltas == total_tokens as u64);
    assert!(model.performance().flushes <= 70);
}
