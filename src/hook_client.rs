//! `katami hook <tool> <event>`: the thin client claude, codex, and agy run.
//!
//! It relays: hook JSON from stdin to the supervisor's socket, and the
//! supervisor's canonical reply back out — formatted into the tool's native
//! hook-output shape. claude and codex speak `hookSpecificOutput`, agy speaks
//! strict protojson (`injectSteps` with nested `systemMessage`); pi and
//! opencode consume the canonical reply directly in their TS relays and never
//! run this.
//!
//! Every failure path prints `{}` and exits 0 — a hook must never wound the
//! session it serves. That includes the missing-socket case, which is also
//! the arming gate: a headless reviewer or an unsupervised session has no
//! socket env, so its hooks no-op instantly.

use anyhow::Result;
use std::io::{BufReader, Read};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::hook_protocol::{self, HookRequest, SOCKET_ENV_VAR, Tool};
use crate::paths;

const TIMEOUT: Duration = Duration::from_millis(1500);

pub fn run(tool: Tool, event: &str) -> Result<()> {
    let reply = relay(tool, event).unwrap_or_else(|_| serde_json::json!({}));
    println!("{}", format_reply(tool, event, &reply));
    Ok(())
}

fn relay(tool: Tool, event: &str) -> Result<serde_json::Value> {
    let socket_path = std::env::var(SOCKET_ENV_VAR)?;

    let mut payload = String::new();
    std::io::stdin().read_to_string(&mut payload)?;

    let raw: serde_json::Value = serde_json::from_str(&payload)?;
    if tool == Tool::Agy && should_skip_agy(event, &raw) {
        return Ok(serde_json::json!({}));
    }

    let (supervisor_event, normalized) = match tool {
        Tool::Agy => (
            if event == "PreInvocation" { "UserPromptSubmit" } else { event },
            normalize_agy_payload(&raw),
        ),
        _ => (event, raw),
    };

    let (config_dir, config_home) = match tool {
        Tool::Claude => (paths::claude_config_dir(), Some(paths::claude_config_home())),
        _ => (None, None),
    };
    let request = HookRequest {
        event: supervisor_event.to_string(),
        tool,
        config_dir,
        config_home,
        payload: normalized,
    };

    let mut stream = UnixStream::connect(&socket_path)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    hook_protocol::write_frame(&mut stream, &request)?;
    hook_protocol::read_reply(&mut BufReader::new(&mut stream))
}

/// Turns the canonical `{"context": ...}` reply into the tool's native shape.
/// An empty or absent context becomes `{}` — nothing to inject. Claude wraps
/// the context in `<katami-memory>` sentinels so its transcript parser can
/// strip its own injection back out; codex and agy need no sentinel because
/// their parsers filter injected context structurally.
fn format_reply(tool: Tool, event: &str, reply: &serde_json::Value) -> serde_json::Value {
    let Some(context) = reply["context"].as_str().filter(|it| !it.is_empty()) else {
        return serde_json::json!({});
    };
    if tool == Tool::Agy {
        return match event {
            "SessionStart" | "PreInvocation" => serde_json::json!({
                "injectSteps": [{
                    "systemMessage": {
                        "systemMessage": context
                    }
                }]
            }),
            _ => serde_json::json!({}),
        };
    }
    let context = match tool {
        Tool::Claude => format!("<katami-memory>\n{context}\n</katami-memory>"),
        _ => context.to_string(),
    };
    serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": event,
            "additionalContext": context
        }
    })
}

/// agy fires PreInvocation before every model call in a turn; only the first
/// (`invocationNum == 0`, or omitted under proto3 default elision) starts a
/// new user turn.
fn should_skip_agy(event: &str, payload: &serde_json::Value) -> bool {
    event == "PreInvocation" && payload["invocationNum"].as_u64().unwrap_or(0) != 0
}

/// Maps agy's camelCase protojson hook fields onto the snake_case names the
/// supervisor reads.
fn normalize_agy_payload(raw: &serde_json::Value) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if let Some(id) = raw["conversationId"].as_str() {
        map.insert("session_id".into(), serde_json::json!(id));
    }
    if let Some(path) = raw["transcriptPath"].as_str() {
        map.insert("transcript_path".into(), serde_json::json!(path));
    }
    let cwd = raw["cwd"]
        .as_str()
        .or_else(|| raw["workspacePaths"][0].as_str());
    if let Some(cwd) = cwd {
        map.insert("cwd".into(), serde_json::json!(cwd));
    }
    if let Some(prompt) = raw["lastUserInput"].as_str() {
        map.insert("prompt".into(), serde_json::json!(prompt));
    }
    serde_json::Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_wraps_injected_context_in_sentinels() {
        let reply = serde_json::json!({ "context": "a memory" });
        let out = format_reply(Tool::Claude, "UserPromptSubmit", &reply);
        let injected = out["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
        assert!(injected.starts_with("<katami-memory>"));
        assert!(injected.contains("a memory"));
    }

    #[test]
    fn codex_gets_bare_context_no_sentinels() {
        let reply = serde_json::json!({ "context": "a memory" });
        let out = format_reply(Tool::Codex, "SessionStart", &reply);
        assert_eq!(
            out["hookSpecificOutput"]["additionalContext"],
            "a memory"
        );
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
    }

    #[test]
    fn empty_context_is_an_empty_object() {
        assert_eq!(format_reply(Tool::Claude, "Stop", &serde_json::json!({})), serde_json::json!({}));
        assert_eq!(
            format_reply(Tool::Codex, "Stop", &serde_json::json!({ "context": "" })),
            serde_json::json!({})
        );
        assert_eq!(
            format_reply(Tool::Agy, "PreInvocation", &serde_json::json!({ "context": "" })),
            serde_json::json!({})
        );
    }

    #[test]
    fn agy_formats_context_as_inject_steps_system_message() {
        let reply = serde_json::json!({ "context": "a memory" });
        let out = format_reply(Tool::Agy, "PreInvocation", &reply);
        assert_eq!(
            out,
            serde_json::json!({
                "injectSteps": [{
                    "systemMessage": {
                        "systemMessage": "a memory"
                    }
                }]
            })
        );
        assert_eq!(format_reply(Tool::Agy, "SessionStart", &reply), out);
        assert_eq!(format_reply(Tool::Agy, "Stop", &reply), serde_json::json!({}));
    }

    #[test]
    fn agy_normalizes_camel_case_payload_and_gates_follow_up_invocations() {
        let raw = serde_json::json!({
            "conversationId": "conv-1",
            "transcriptPath": "/home/u/.gemini/antigravity-cli/brain/conv-1/.system_generated/logs/transcript.jsonl",
            "workspacePaths": ["/work/app"],
            "lastUserInput": "fix the deploy",
            "invocationNum": 0
        });
        assert!(!should_skip_agy("PreInvocation", &raw));
        assert!(!should_skip_agy("PreInvocation", &serde_json::json!({})));
        assert!(should_skip_agy("PreInvocation", &serde_json::json!({ "invocationNum": 1 })));
        assert!(!should_skip_agy("Stop", &serde_json::json!({ "invocationNum": 2 })));

        let normalized = normalize_agy_payload(&raw);
        assert_eq!(normalized["session_id"], "conv-1");
        assert_eq!(
            normalized["transcript_path"],
            "/home/u/.gemini/antigravity-cli/brain/conv-1/.system_generated/logs/transcript.jsonl"
        );
        assert_eq!(normalized["cwd"], "/work/app");
        assert_eq!(normalized["prompt"], "fix the deploy");
    }
}
