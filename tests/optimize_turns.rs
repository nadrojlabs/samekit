//! Per-turn usage records (`SessionDigest::turns`) for `samekit optimize`, parsed from the
//! purpose-built samples in `tests/fixtures/optimize/`.

use samekit::handoff::adapters::{antigravity, claude, codex, grok};
use samekit::handoff::digest::TurnRecord;
use serde_json::json;
use std::io::Cursor;

const CLAUDE: &str = include_str!("fixtures/optimize/claude.jsonl");
const CODEX: &str = include_str!("fixtures/optimize/codex.jsonl");
const ANTIGRAVITY: &str = include_str!("fixtures/optimize/antigravity.jsonl");

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn claude_counts_each_api_message_once() {
    let d = claude::parse(Cursor::new(CLAUDE), "s1").unwrap();
    // Three lines of msg_1, three of msg_2, one subagent, one synthetic (no usage), one more.
    assert_eq!(d.turns.len(), 4);

    let first = &d.turns[0];
    assert_eq!(first.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(first.effort.as_deref(), Some("high")); // from the `api-request` line
    assert_eq!(first.at, Some(1_796_896_805)); // 2026-12-10T10:00:05Z, the message's first line
    assert_eq!(
        (
            first.input,
            first.cache_write,
            first.cache_read,
            first.output
        ),
        (5, 20_000, 0, 120)
    );
    assert_eq!(first.tools, strings(&["Grep", "Read"]));
    assert_eq!((first.edits, first.failed_commands), (0, 0));
    assert!(!first.subagent);

    let second = &d.turns[1];
    assert_eq!(second.effort.as_deref(), Some("medium")); // from the `api-request-blob` line
    assert_eq!(second.tools, strings(&["Edit", "Bash", "Bash"]));
    assert_eq!(second.edits, 1);
    assert_eq!(second.failed_commands, 1); // `cargo test` failed, `cargo fmt` didn't
    assert_eq!(second.context(), 20_503);

    let sub = &d.turns[2];
    assert!(sub.subagent);
    assert_eq!(sub.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(sub.input, 900);

    let last = &d.turns[3];
    assert_eq!(last.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(last.cache_read, 20_500);
    assert!(last.tools.is_empty());

    // The handoff view is unchanged: the subagent's work stays out of it.
    assert_eq!(d.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(d.edits.len(), 1);
    assert_eq!(d.commands.len(), 2);
}

#[test]
fn codex_records_one_turn_per_usage_step() {
    let d = codex::parse(Cursor::new(CODEX), "c1").unwrap();
    // Four usage events: one repeats the previous total and one has no info.
    assert_eq!(d.turns.len(), 3);

    let first = &d.turns[0];
    assert_eq!(first.model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(first.effort.as_deref(), Some("high"));
    assert_eq!(
        (
            first.input,
            first.cache_write,
            first.cache_read,
            first.output
        ),
        (30_000, 0, 0, 500)
    );
    // The work done before the event belongs to the step it reports.
    assert_eq!(
        first.tools,
        strings(&["CommandExecution", "CommandExecution"])
    );
    assert_eq!(first.failed_commands, 1);

    let second = &d.turns[1];
    assert_eq!(second.model.as_deref(), Some("gpt-6-luna"));
    assert_eq!(second.effort.as_deref(), Some("low"));
    // Cached input is inside `input_tokens`: 32,000 total, 29,000 of it cached.
    assert_eq!((second.input, second.cache_read), (3_000, 29_000));
    assert_eq!(second.tools, strings(&["FileChange", "McpToolCall"]));
    assert_eq!(second.edits, 2); // the declined change doesn't count

    let third = &d.turns[2];
    assert_eq!(
        (third.input, third.cache_read, third.output),
        (1_000, 32_000, 50)
    );
    assert!(third.tools.is_empty());

    assert_eq!(d.context_tokens, Some(33_000)); // handoff's view is unchanged
}

#[test]
fn antigravity_splits_effort_from_the_model() {
    let d = antigravity::parse(Cursor::new(ANTIGRAVITY), "a1").unwrap();
    assert_eq!(d.turns.len(), 3);

    let models: Vec<(Option<&str>, Option<&str>)> = d
        .turns
        .iter()
        .map(|t| (t.model.as_deref(), t.effort.as_deref()))
        .collect();
    assert_eq!(
        models,
        vec![
            (Some("gemini-4-neon"), Some("high")),
            (Some("gemini-4-hydrogen"), Some("high")),
            (Some("claude-opus-5-5"), Some("medium")),
        ]
    );

    let first = &d.turns[0];
    assert_eq!(
        (first.input, first.cache_read, first.output),
        (40_000, 0, 900)
    );
    assert_eq!(first.cache_write, 0); // not recorded by Antigravity
    assert_eq!(first.tools, strings(&["grep_search", "view_file"]));

    let second = &d.turns[1];
    assert_eq!((second.input, second.cache_read), (1_200, 38_000));
    assert_eq!(second.edits, 1);
    assert_eq!(second.failed_commands, 1);

    assert_eq!(d.turns[2].context(), 52_000);
    assert_eq!(d.model.as_deref(), Some("claude-opus-5-5-medium")); // handoff keeps the raw id
}

#[test]
fn grok_records_the_model_of_each_message() {
    let data = json!({"modelConfig": {"modelName": "grok-4.7"}, "contextTokensUsed": 9000});
    let bubbles = [
        json!({"type": 1, "createdAt": "2026-12-10T10:00:00.000Z", "text": "Find the bug.",
               "modelInfo": {"modelName": "grok-4.7"}, "tokenCount": {"inputTokens": 0, "outputTokens": 0}}),
        json!({"type": 2, "createdAt": "2026-12-10T10:00:01.000Z", "text": "",
               "toolFormerData": {"name": "run_terminal_command_v2", "status": "completed",
                                  "params": "{\"command\": \"npm test\"}",
                                  "result": "{\"output\": \"FAIL\", \"exitCode\": 1}"}}),
        json!({"type": 2, "createdAt": "2026-12-10T10:00:02.000Z", "text": "",
               "toolFormerData": {"name": "edit_file_v2", "status": "completed",
                                  "params": "{\"relativeWorkspacePath\": \"src/a.ts\"}"}}),
        json!({"type": 1, "createdAt": "2026-12-10T10:01:00.000Z", "text": "Now tidy up.",
               "modelInfo": {"modelName": "composer-2.5"},
               "tokenCount": {"inputTokens": 1200, "outputTokens": 80}}),
    ]
    .map(|b| b.to_string());

    let d = grok::parse("g1", &data, &bubbles, None);
    assert_eq!(d.turns.len(), 2);
    assert_eq!(
        d.turns[0],
        TurnRecord {
            at: Some(1_796_896_800),
            model: Some("grok-4.7".into()),
            tools: strings(&["run_terminal_command_v2", "edit_file_v2"]),
            edits: 1,
            failed_commands: 1,
            ..TurnRecord::default()
        }
    );
    assert_eq!(d.turns[1].model.as_deref(), Some("composer-2.5")); // a mid-chat switch
    assert_eq!((d.turns[1].input, d.turns[1].output), (1_200, 80));
}
