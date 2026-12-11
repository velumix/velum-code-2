use super::*;
#[test]
fn codex_mcp_images_do_not_dump_base64_in_tool_results() {
    let mut stream = Stream::new(Provider::Codex);
    let line = serde_json::json!({"type":"item.completed","item":{"id":"shot","type":"mcp_tool_call","tool":"browser_screenshot","status":"completed","result":{"content":[{"type":"image","mimeType":"image/png","data":"private-image-binary"}]}}}).to_string();
    let events = stream.fold_line(&line);
    let text = events
        .iter()
        .find_map(|event| match event {
            Event::ToolResult { text, .. } => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(text.contains("image/png"));
    assert!(!text.contains("private-image-binary"));
}
#[test]
fn antigravity_usage_sums_step_snapshots_once_instead_of_lifetime_result() {
    let mut stream = Stream::new(Provider::Antigravity);
    let first = r#"{"event":"step_update","step_update":{"step_index":8,"step_type":"agent_response","state":"DONE","usage":{"input_tokens":100,"output_tokens":30,"thinking_tokens":4,"cache_read_tokens":70}}}"#;
    assert!(
        matches!(&stream.fold_line(first)[0], Event::Usage { turn:Some(turn),.. } if turn.output_tokens == Some(30))
    );
    assert!(stream.fold_line(first).is_empty());
    stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":9,"step_type":"checkpoint","state":"DONE","usage":{"input_tokens":20,"output_tokens":5,"thinking_tokens":0,"cache_read_tokens":0}}}"#);
    let events = stream.fold_line(r#"{"event":"result","result":{"status":"SUCCESS","num_turns":3,"usage":{"input_tokens":9000,"output_tokens":1000,"thinking_tokens":300,"cache_read_tokens":6000}}}"#);
    assert!(
        matches!(&events[0], Event::Usage {turn:Some(turn),..} if turn.output_tokens == Some(35) && turn.input_tokens == Some(120) && turn.reasoning_output_tokens == Some(4))
    );
    let mut unknown = Stream::new(Provider::Antigravity);
    assert_eq!(unknown.fold_line(r#"{"event":"result","result":{"status":"SUCCESS","num_turns":2,"usage":{"output_tokens":1000}}}"#).len(), 1);
    let mut fresh = Stream::new(Provider::Antigravity);
    assert!(
        matches!(&fresh.fold_line(r#"{"event":"result","result":{"status":"SUCCESS","num_turns":1,"usage":{"output_tokens":30}}}"#)[0], Event::Usage {turn:Some(turn),..} if turn.output_tokens == Some(30))
    );
}
#[test]
fn opencode_folds_text_tools_usage_and_session() {
    // Real `opencode run --format json` lines (v2.4.3).
    let mut stream = Stream::new(Provider::OpenCode);
    let events = stream.fold_line(r#"{"type":"step_start","timestamp":1796165879972,"sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","part":{"id":"prt_a","sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","messageID":"msg_a","type":"step-start"}}"#);
    assert!(matches!(&events[0], Event::Activity { .. }));
    assert_eq!(
        stream.session_id.as_deref(),
        Some("ses_dcc2bc02dffeWmYBMzWt1QBnvX")
    );
    let text_line = r#"{"type":"text","timestamp":1796165880004,"sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","part":{"id":"prt_b","sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","messageID":"msg_a","type":"text","text":"OK","time":{"start":1796165879985,"end":1796165880004}}}"#;
    let events = stream.fold_line(text_line);
    assert!(matches!(&events[0], Event::AssistantDelta { text } if text == "OK"));
    let tool_line = r#"{"type":"tool_use","timestamp":1796165907286,"sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","part":{"partID":"prt_c","sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","messageID":"msg_a","type":"tool","id":"call_8157","tool":"read","state":{"status":"completed","input":{"path":"probe.txt"},"output":"1: hello-probe","title":"read"}}}"#;
    let events = stream.fold_line(tool_line);
    assert_eq!(events.len(), 3);
    assert!(matches!(&events[0], Event::ToolStart { name, .. } if name == "read"));
    assert!(matches!(&events[2], Event::ToolEnd { status, .. } if status == "completed"));
    let finish = r#"{"type":"step_finish","timestamp":1796165880015,"sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","part":{"id":"prt_d","sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","messageID":"msg_a","type":"step-finish","reason":"stop","cost":0,"tokens":{"input":4504,"output":12,"reasoning":1,"cache":{"read":4096,"write":0}}}}"#;
    let events = stream.fold_line(finish);
    assert!(
        matches!(&events[0], Event::Usage { turn: Some(turn), .. } if turn.input_tokens == Some(4504) && turn.output_tokens == Some(12) && turn.cached_input_tokens == Some(4096) && turn.reasoning_output_tokens == Some(1))
    );
    assert!(matches!(&events[1], Event::TurnEnd { status, .. } if status == "completed"));
    let free_limit = r#"{"type":"error","timestamp":1796166407271,"sessionID":"ses_dcc2bc02dffeWmYBMzWt1QBnvX","error":{"type":"provider.free-limit","message":"Free usage limit reached.","status":429}}"#;
    let events = stream.fold_line(free_limit);
    assert!(
        matches!(&events[0], Event::TurnEnd { status, reason: Some(reason), .. } if status == "failed" && reason.contains("Free usage limit"))
    );
}
#[test]
fn mimo_api_error_surfaces_nested_message() {
    // Real `mimo run --format json` line without credentials (0.1.18).
    let mut stream = Stream::new(Provider::MiMo);
    let events = stream.fold_line(r#"{"type":"error","timestamp":1796502657857,"sessionID":"ses_ffe5db818f9ccfferPpZyK2qNX","error":{"name":"APIError","data":{"message":"Invalid API Key: Please provide valid API Key","statusCode":401,"isRetryable":false}}}"#);
    assert_eq!(
        stream.session_id.as_deref(),
        Some("ses_ffe5db818f9ccfferPpZyK2qNX")
    );
    assert!(
        matches!(&events[0], Event::TurnEnd { status, reason: Some(reason), .. } if status == "failed" && reason == "MiMo Code: Invalid API Key: Please provide valid API Key")
    );
}
#[test]
fn muse_usage_root_id_is_captured_only_from_valid_root_lifecycle() {
    let mut stream = Stream::new(Provider::Muse);
    stream.fold_line(r#"{"payload_type":"run.lifecycle.started","stream":{"kind":"session"},"payload":{"command_id":"12855d17-053b-443b-b0f7-d6c1779762b9","run_stream":{"kind":"run","id":"12855d17-053b-443b-b0f7-d6c1779762b9"}}}"#);
    assert_eq!(
        stream.run_id.as_deref(),
        Some("12855d17-053b-443b-b0f7-d6c1779762b9")
    );
    stream.fold_line(r#"{"payload_type":"run.lifecycle.started","stream":{"kind":"session"},"payload":{"command_id":"11111111-1111-4111-8111-111111111111","run_stream":{"kind":"run","id":"11111111-1111-4111-8111-111111111111"}}}"#);
    assert_eq!(
        stream.run_id.as_deref(),
        Some("12855d17-053b-443b-b0f7-d6c1779762b9")
    );
}
#[test]
fn stderr_denial_corrects_only_the_latest_command_without_output_evidence() {
    let done = r#"{"event":"step_update","step_update":{"step_index":8,"step_type":"tool","tool_name":"run_command","state":"DONE","tool_info":{"parameters":{"CommandLine":"probe"}}}}"#;
    let mut stream = Stream::new(Provider::Antigravity);
    stream.fold_line(done);
    assert!(
        matches!(&stream.permission_denied()[0], Event::ToolEnd{task_id,status,..} if task_id == "agy-8" && status == "blocked")
    );
    assert!(stream.permission_denied().is_empty());
    let mut stream = Stream::new(Provider::Antigravity);
    stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":8,"step_type":"tool","tool_name":"run_command","state":"ACTIVE","tool_info":{"output":"actual tool output"}}}"#);
    stream.fold_line(done); // Terminal snapshot omits previously emitted output.
    assert!(stream.permission_denied().is_empty());
    let mut stream = Stream::new(Provider::Antigravity);
    stream.fold_line(done);
    stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":9,"step_type":"tool","tool_name":"read_file","state":"ACTIVE","tool_info":{}}}"#);
    assert!(stream.permission_denied().is_empty());
}
#[test]
fn antigravity_error_state_and_denied_actions_do_not_report_success() {
    let mut stream = Stream::new(Provider::Antigravity);
    let events = stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":2,"step_type":"tool","tool_name":"run_command","state":"ERROR","tool_info":{"error":{"type":"TOOL_ERROR","message":"permission check failed: user denied permission to run command"}}}}"#);
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::ToolEnd{status,..} if status == "blocked")));
    let events = stream.fold_line(r#"{"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"command","display_name":"RunCommand"}]}}"#);
    assert!(
        matches!(&events[0], Event::TurnEnd{status,reason:Some(reason),..} if status == "blocked"
                && reason.contains("permissions.allow")
                && reason.contains("~/.gemini/antigravity-cli/settings.json"))
    );
}
#[test]
fn codex_shell_access_error_is_failed_even_with_zero_exit() {
    let mut stream = Stream::new(Provider::Codex);
    let events = stream.fold_line(r#"{"type":"item.completed","item":{"id":"zero","type":"command_execution","status":"completed","exit_code":0,"aggregated_output":"Get-ChildItem : Access is denied.\n    + CategoryInfo : PermissionDenied\n    + FullyQualifiedErrorId : UnauthorizedAccessException"}}"#);
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::ToolEnd {status,reason:Some(_),..} if status == "failed")));
}
#[test]
fn codex_resumes_only_its_own_id_and_does_not_duplicate_message_updates() {
    let mut stream = Stream::new(Provider::Codex);
    stream.fold_line(
        r#"{"type":"thread.started","thread_id":"62c2d305-9dd5-4c94-b4c0-667eb612f401"}"#,
    );
    assert!(stream.session_id.is_some());
    assert_eq!(
        stream.fold_line(
            r#"{"type":"item.updated","item":{"id":"one","type":"agent_message","text":"Hello"}}"#
        ),
        vec![Event::AssistantDelta {
            text: "Hello".into()
        }]
    );
    assert_eq!(stream.fold_line(r#"{"type":"item.completed","item":{"id":"one","type":"agent_message","text":"Hello there"}}"#), vec![Event::AssistantDelta { text: " there".into() }]);
    assert!(stream.fold_line(r#"{"type":"item.completed","item":{"id":"one","type":"agent_message","text":"Hello there"}}"#).is_empty());
    assert!(
        matches!(&stream.fold_line(r#"{"type":"turn.failed","error":{"message":"Sign in required"}}"#)[0], Event::TurnEnd { status, reason: Some(reason), .. } if status == "failed" && reason == "Sign in required")
    );
}
#[test]
fn antigravity_streams_tools_and_terminal_failures() {
    let mut stream = Stream::new(Provider::Antigravity);
    let events = stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":2,"step_type":"tool","tool_name":"run_command","state":"DONE","tool_info":{"output":"result"}}}"#);
    assert!(matches!(&events[0], Event::ToolStart { name, .. } if name == "run_command"));
    assert!(matches!(&events[2], Event::ToolEnd { status, .. } if status == "completed"));
    assert!(
        matches!(&stream.fold_line(r#"{"event":"result","result":{"status":"ERROR","error":"Authentication required"}}"#)[0], Event::TurnEnd { status, .. } if status == "failed")
    );
    assert!(stream.fold_line("not json").is_empty());
}
#[test]
fn antigravity_empty_function_call_glitch_recovers_when_response_is_present() {
    let mut stream = Stream::new(Provider::Antigravity);
    let events = stream.fold_line(r#"{"event":"result","result":{"status":"ERROR","response":"Task completed.","error":"Malformed function call: Failed to parse function call: Function call is empty - no input to parse."}}"#);
    assert!(
        matches!(&events[0], Event::TurnEnd { status, text: Some(t), reason: None } if status == "completed" && t == "Task completed.")
    );

    let mut empty_stream = Stream::new(Provider::Antigravity);
    let events = empty_stream.fold_line(r#"{"event":"result","result":{"status":"ERROR","response":"","error":"Malformed function call: Failed to parse function call: Function call is empty - no input to parse."}}"#);
    assert!(
        matches!(&events[0], Event::TurnEnd { status, reason: Some(r), .. } if status == "failed" && r.contains("without visible text"))
    );
}
#[test]
fn claude_deduplicates_streamed_text_and_folds_tools_and_usage() {
    let mut stream = Stream::new(Provider::Claude);
    let sid = "62c2d305-9dd5-4c94-b4c0-667eb612f401";
    assert!(matches!(
        &stream.fold_line(&format!(r#"{{"type":"system","subtype":"init","session_id":"{sid}"}}"#))[0],
        Event::Activity { text } if text == "Thinking…"
    ));
    assert_eq!(stream.session_id.as_deref(), Some(sid));
    assert!(stream
        .fold_line(
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1"}}}"#
        )
        .is_empty());
    assert_eq!(
            stream.fold_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi "}}}"#),
            vec![Event::AssistantDelta { text: "Hi ".into() }]
        );
    // Full assistant message repeats already-streamed prefix, plus starts a Bash tool.
    let assistant = stream.fold_line(r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"text","text":"Hi there"},{"type":"tool_use","id":"tu_1","name":"Bash","input":{"command":"git status"}}]}}"#);
    assert!(assistant.contains(&Event::AssistantDelta {
        text: "there".into()
    }));
    assert!(assistant.contains(&Event::ToolStart {
        task_id: "tu_1".into(),
        name: "Bash".into(),
        detail: Some("git status".into())
    }));
    let user = stream.fold_line(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu_1","content":"clean","is_error":false}]}}"#);
    assert!(user.contains(&Event::ToolEnd {
        task_id: "tu_1".into(),
        status: "completed".into(),
        reason: None
    }));
    let result = stream.fold_line(r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":450,"result":"Hi there","usage":{"input_tokens":10,"cache_read_input_tokens":4,"output_tokens":2}}"#);
    assert!(
        matches!(&result[0], Event::Usage { turn: Some(t), .. } if t.input_tokens == Some(10) && t.elapsed_ms == Some(450))
    );
    assert!(matches!(&result[1], Event::TurnEnd { status, .. } if status == "completed"));
}
#[test]
fn claude_streams_reasoning_opens_tools_early_and_attaches_structured_input() {
    let mut stream = Stream::new(Provider::Claude);
    stream.fold_line(r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_2"}},"parent_tool_use_id":null}"#);
    let start = stream.fold_line(r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}},"parent_tool_use_id":null}"#);
    assert!(start.contains(&Event::Reasoning {
        id: "msg_2:0".into(),
        text: String::new()
    }));
    assert_eq!(
            stream.fold_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Checking the tests first."}},"parent_tool_use_id":null}"#),
            vec![Event::Reasoning {
                id: "msg_2:0".into(),
                text: "Checking the tests first.".into()
            }]
        );
    // Shape captured from Claude Code 2.1.302: the card opens while the
    // input is still streaming.
    assert_eq!(
            stream.fold_line(r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01","name":"Edit","input":{},"caller":{"type":"direct"}}},"parent_tool_use_id":null}"#),
            vec![Event::ToolStart {
                task_id: "toolu_01".into(),
                name: "Edit".into(),
                detail: None
            }]
        );
    let line = r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"tool_use","id":"toolu_01","name":"Edit","input":{"file_path":"src/lib.rs","old_string":"a","new_string":"b"}}]},"parent_tool_use_id":null}"#;
    let assistant = stream.fold_line(line);
    assert!(!assistant
        .iter()
        .any(|e| matches!(e, Event::ToolStart { .. })));
    assert!(assistant.contains(&Event::ToolInput {
        task_id: "toolu_01".into(),
        detail: Some("src/lib.rs".into()),
        input: serde_json::json!({"file_path":"src/lib.rs","old_string":"a","new_string":"b"}),
        parent: None,
    }));
    assert!(assistant.contains(&Event::ToolDelta {
        task_id: "toolu_01".into(),
        text: "src/lib.rs\n".into()
    }));
    // A repeated record refreshes the input without repeating the detail line.
    let again = stream.fold_line(line);
    assert!(again.iter().any(|e| matches!(e, Event::ToolInput { .. })));
    assert!(!again.iter().any(|e| matches!(e, Event::ToolDelta { .. })));
}
#[test]
fn claude_subagent_text_stays_out_of_the_answer_while_its_tools_nest() {
    let mut stream = Stream::new(Provider::Claude);
    assert!(stream
            .fold_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"inner"}},"parent_tool_use_id":"toolu_task"}"#)
            .is_empty());
    let events = stream.fold_line(r#"{"type":"assistant","message":{"id":"msg_sub","content":[{"type":"text","text":"Subagent notes"},{"type":"tool_use","id":"toolu_inner","name":"Grep","input":{"pattern":"TODO"}}]},"parent_tool_use_id":"toolu_task"}"#);
    assert!(!events
        .iter()
        .any(|e| matches!(e, Event::AssistantDelta { .. })));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::ToolInput { task_id, parent: Some(parent), .. }
            if task_id == "toolu_inner" && parent == "toolu_task"
    )));
}
#[test]
fn claude_rate_limits_report_each_subscription_window() {
    use crate::events::LimitWindow;
    let mut stream = Stream::new(Provider::Claude);
    // Captured from Claude Code 2.1.302 on a Claude Pro sign-in.
    let events = stream.fold_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1794540600,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":0.56,"resetsAt":1794540600},"seven_day":{"utilization":0.24,"resetsAt":1795032000}}},"uuid":"c06bdb5e","session_id":"8c85e3f8-d20b-49ad-89f0-2efc8b8506bc"}"#);
    assert_eq!(
        events,
        vec![Event::RateLimit {
            status: "allowed".into(),
            windows: vec![
                LimitWindow {
                    name: "five_hour".into(),
                    utilization: Some(0.56),
                    resets_at: Some(1794540600)
                },
                LimitWindow {
                    name: "seven_day".into(),
                    utilization: Some(0.24),
                    resets_at: Some(1795032000)
                },
            ]
        }]
    );
    // Records without unified windows still describe the active window.
    let events = stream.fold_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1794540600,"rateLimitType":"five_hour","utilization":0.9}}"#);
    assert_eq!(
        events,
        vec![Event::RateLimit {
            status: "allowed_warning".into(),
            windows: vec![LimitWindow {
                name: "five_hour".into(),
                utilization: Some(0.9),
                resets_at: Some(1794540600)
            }]
        }]
    );
}
#[test]
fn bounded_input_caps_large_file_contents_but_keeps_shape() {
    let input = serde_json::json!({"file_path":"a.txt","content":"x".repeat(40_000)});
    let value = bounded_input(&input);
    let content = value["content"].as_str().unwrap();
    assert!(content.ends_with("…[truncated]"));
    assert!(content.len() < 20_000);
    assert_eq!(value["file_path"], "a.txt");
}
#[test]
fn bonsai_streams_reasoning_tool_inputs_todos_and_context() {
    let mut stream = Stream::new(Provider::Bonsai);
    let thinking = stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":1,"step_type":"thinking","thinking_delta":"Inspecting files first"}}"#);
    assert!(thinking.contains(&Event::Reasoning {
        id: "agy-think-1".into(),
        text: "Inspecting files first".into()
    }));

    let edit_events = stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":2,"step_type":"tool","tool_name":"edit_file","state":"RUNNING","tool_info":{"parameters":{"path":"src/main.rs","old_text":"old","new_text":"new"}}}}"#);
    assert!(edit_events.contains(&Event::ToolStart {
        task_id: "agy-2".into(),
        name: "edit_file".into(),
        detail: Some("src/main.rs".into())
    }));
    assert!(edit_events.contains(&Event::ToolInput {
        task_id: "agy-2".into(),
        detail: Some("src/main.rs".into()),
        input: serde_json::json!({"path":"src/main.rs","old_text":"old","new_text":"new"}),
        parent: None,
    }));

    let todo_events = stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":3,"step_type":"tool","tool_name":"write_todos","state":"DONE","tool_info":{"parameters":{"items":[{"text":"Audit UI","status":"completed"}]},"output":"Updated 1 todo items"},"todos":[{"text":"Audit UI","status":"completed"}]}}"#);
    assert!(todo_events.contains(&Event::Todos {
        items: vec![TodoItem {
            text: "Audit UI".into(),
            status: "completed".into()
        }]
    }));

    let usage_events = stream.fold_line(r#"{"event":"step_update","step_update":{"step_index":4,"step_type":"agent_response","text_delta":"","usage":{"input_tokens":500,"cache_read_tokens":250,"output_tokens":80,"thinking_tokens":30},"context":{"used_tokens":580,"window_tokens":65536}}}"#);
    assert!(matches!(
        &usage_events[0],
        Event::Usage { context: Some(ctx), turn: Some(turn) }
            if ctx.used_tokens == 580 && ctx.window_tokens == Some(65536) && turn.cached_input_tokens == Some(250) && turn.reasoning_output_tokens == Some(30)
    ));
}
