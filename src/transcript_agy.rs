//! Parsing Antigravity (`agy`) transcripts.
//!
//! agy writes `~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`,
//! one JSON step per line. User prompts arrive as `USER_INPUT` steps wrapped in
//! `<USER_REQUEST>…</USER_REQUEST>` alongside trailing metadata tags; model
//! replies arrive as `PLANNER_RESPONSE` steps whose `content` holds only
//! visible assistant prose (tool-only steps omit `content`, and `thinking`
//! lives in its own field). Hook-injected context lands in `SYSTEM_MESSAGE`
//! steps, so keeping only `USER_INPUT` and `PLANNER_RESPONSE` is the structural
//! self-ingestion guard.

use serde_json::Value;

use crate::transcript::{self, Role, Turn};

pub fn turn_from(record: &Value) -> Option<Turn> {
    match record["type"].as_str()? {
        "USER_INPUT" => {
            let content = record["content"].as_str()?;
            transcript::new_turn(Role::User, unwrap_user_request(content).to_string())
        }
        "PLANNER_RESPONSE" => {
            let content = record["content"].as_str()?;
            transcript::new_turn(Role::Assistant, content.trim().to_string())
        }
        _ => None,
    }
}

fn unwrap_user_request(content: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    if let Some(start) = content.find(OPEN) {
        let body = &content[start + OPEN.len()..];
        if let Some(end) = body.find(CLOSE) {
            return body[..end].trim();
        }
    }
    content.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn extracts_user_requests_and_assistant_responses() {
        let user = record(
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>\nI prefer rebase over merge\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-15.\n</ADDITIONAL_METADATA>"}"#,
        );
        let plain_user = record(
            r#"{"step_index":1,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"plain prompt"}"#,
        );
        let assistant = record(
            r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","thinking":"internal","content":"Rebased the branch."}"#,
        );

        let turn = turn_from(&user).unwrap();
        assert!(turn.role == Role::User);
        assert_eq!(turn.text, "I prefer rebase over merge");

        assert_eq!(turn_from(&plain_user).unwrap().text, "plain prompt");

        let reply = turn_from(&assistant).unwrap();
        assert!(reply.role == Role::Assistant);
        assert_eq!(reply.text, "Rebased the branch.");
    }

    #[test]
    fn skips_injected_system_messages_tool_calls_and_checkpoints() {
        let system = record(
            r#"{"step_index":1,"source":"SYSTEM","type":"SYSTEM_MESSAGE","content":"Memories about this project: ..."}"#,
        );
        let tool_only = record(
            r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","thinking":"let me check","tool_calls":[{"name":"run_command"}]}"#,
        );
        let tool_result = record(
            r#"{"step_index":3,"source":"MODEL","type":"GENERIC","content":"Command exited with code 0."}"#,
        );
        let checkpoint = record(
            r##"{"step_index":4,"source":"SYSTEM","type":"CHECKPOINT","content":"# Resuming from a compaction"}"##,
        );

        assert!(turn_from(&system).is_none());
        assert!(turn_from(&tool_only).is_none());
        assert!(turn_from(&tool_result).is_none());
        assert!(turn_from(&checkpoint).is_none());
    }
}
