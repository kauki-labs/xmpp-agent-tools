//! What the loop says in chat, and how it reads the agent's permission options. Pure.

use serde_json::Value;
use xmpp_agent_acp::PermOption;
use xmpp_agent_client::router::{Reason, Rejected};
use xmpp_agent_common::redact::redact;

use crate::split::{MAX_MESSAGE_CHARS, split_message};

/// Longest tool line, in characters.
pub const TOOL_LINE_MAX_CHARS: usize = 200;

/// Longest error text of a failed turn, in characters.
pub const TURN_ERROR_MAX_CHARS: usize = 200;

/// The help text of `/help`.
pub const HELP: &str = "Commands: /new starts a fresh session, /resume <id> loads a session, /mode [id] shows or switches mode, /model [id] shows or switches model, /stop cancels the turn, /status shows the state, /help shows this. Other /commands go to the agent when it has them. You can use ! or // instead of / (for clients like Gajim that intercept leading slashes).";

/// One short line for a tool call: formatted generically from ACP `kind`, `title`, and safe redacted fields of `raw_input`.
/// Never prints file contents, edit diffs, or tool output.
pub fn tool_line(kind: &str, title: &str, raw_input: &Value) -> String {
    let base = title.trim();
    let mut detail = String::new();
    if let Some(obj) = raw_input.as_object() {
        let str_field = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        match kind {
            "execute" => {
                if let Some(cmd) = str_field("command")
                    && !base.contains(cmd)
                {
                    detail = cmd.to_owned();
                }
            }
            "edit" => {
                if let Some(path) = str_field("file_path").or_else(|| str_field("path"))
                    && !base.contains(path)
                {
                    detail = path.to_owned();
                }
                if let Some(content) = str_field("content") {
                    let count = content.chars().count();
                    if detail.is_empty() {
                        detail = format!("({count} chars)");
                    } else {
                        detail.push_str(&format!(" ({count} chars)"));
                    }
                }
            }
            "read" | "delete" | "move" => {
                if let Some(path) = str_field("file_path").or_else(|| str_field("path"))
                    && !base.contains(path)
                {
                    detail = path.to_owned();
                }
            }
            "search" => {
                if let Some(pattern) = str_field("pattern").or_else(|| str_field("query"))
                    && !base.contains(pattern)
                {
                    if let Some(path) = str_field("path") {
                        detail = format!("{pattern} in {path}");
                    } else {
                        detail = pattern.to_owned();
                    }
                }
            }
            "fetch" => {
                if let Some(url) = str_field("url")
                    && !base.contains(url)
                {
                    detail = url.to_owned();
                }
            }
            _ => {}
        }
    }

    let combined = match (base.is_empty(), detail.is_empty()) {
        (true, true) => {
            if kind.trim().is_empty() {
                "tool".to_owned()
            } else {
                kind.trim().to_owned()
            }
        }
        (true, false) => format!("{kind}: {detail}"),
        (false, true) => base.to_owned(),
        (false, false) => format!("{base}: {detail}"),
    };

    let redacted = redact(&combined);
    let cut: String = redacted.chars().take(TOOL_LINE_MAX_CHARS).collect();
    format!("tool: {}", cut.replace(['\n', '\r'], " "))
}

/// The messages that end a turn: the agent's text split for chat, or a short note when the turn said nothing.
pub fn turn_messages(text: &str, stop_reason: &str) -> Vec<String> {
    let mut messages = split_message(text, MAX_MESSAGE_CHARS);
    if let Some(error) = stop_reason.strip_prefix("error:") {
        let error: String = redact(error.trim())
            .chars()
            .take(TURN_ERROR_MAX_CHARS)
            .collect();
        messages.push(format!("The turn failed: {error}"));
        return messages;
    }
    let cancelled = stop_reason == "cancelled";
    if messages.is_empty() && !cancelled {
        messages.push("The agent finished without a message.".to_owned());
    }
    if cancelled {
        messages.push("Stopped.".to_owned());
    }
    messages
}

/// The id of the option that allows (or refuses) a call: once first, then always. `None` when the agent offers neither.
pub fn pick_option(options: &[PermOption], allow: bool) -> Option<String> {
    // Never "allow always": that is an allow that outlives one human decision. Refusing "always" is safe.
    let kinds: &[&str] = if allow {
        &["allow_once"]
    } else {
        &["reject_once", "reject_always"]
    };
    kinds
        .iter()
        .find_map(|kind| options.iter().find(|option| option.kind == *kind))
        .map(|option| option.id.clone())
}

/// The name of a tool as the approvers see it: the title, or a placeholder when the agent sent none.
pub fn display_tool(title: &str) -> String {
    if title.trim().is_empty() {
        "an unnamed tool".to_owned()
    } else {
        title.to_owned()
    }
}

/// The prompt sent to the agent after an approval timed out, so it can continue with independent work.
pub fn blocked_prompt(tool: &str) -> String {
    format!(
        "The step \"{tool}\" is blocked on a human who has not answered, so it was denied. Do not retry it. Continue with independent work, \
         and say what you need from the human when you are done."
    )
}

/// The prompt that tells the agent why a call was denied with a note.
pub fn denied_prompt(tool: &str, note: &str) -> String {
    format!("The operator denied the step \"{tool}\": {note} Do not retry it; continue without it.")
}

/// The one-line reply to a rejected message; `None` for an empty message.
pub fn rejection_text(rejected: &Rejected) -> Option<String> {
    let name = &rejected.detail;
    match rejected.reason {
        Reason::Empty => None,
        Reason::Interactive => Some(format!("/{name} only works in a terminal.")),
        Reason::Unknown if name.is_empty() => {
            Some("Unknown command. Send /help for the commands.".to_owned())
        }
        Reason::Unknown if rejected.suggestions.is_empty() => Some(format!(
            "Unknown command /{name}. Send /help for the commands."
        )),
        Reason::Unknown => {
            let suggestions: Vec<String> = rejected
                .suggestions
                .iter()
                .map(|s| format!("/{s}"))
                .collect();
            Some(format!(
                "Unknown command /{name}. Did you mean {}?",
                suggestions.join(", ")
            ))
        }
    }
}

/// Snapshot of loop state rendered for `/status`.
#[derive(Debug, Clone, Copy)]
pub struct StatusInfo<'a> {
    pub running: bool,
    pub busy: bool,
    pub session_id: Option<&'a str>,
    pub pending_approvals: usize,
    pub harness: &'a str,
    pub chat_surface: &'a str,
    pub mode: Option<&'a str>,
    pub model: Option<&'a str>,
}

/// The text of `/status`.
pub fn status_text(info: StatusInfo<'_>) -> String {
    let state = match (info.running, info.busy) {
        (false, _) => "stopped. Send /new to start a new session".to_owned(),
        (true, true) => "running, busy".to_owned(),
        (true, false) => "running, idle".to_owned(),
    };
    let session = info
        .session_id
        .map(|id| format!(" Session: {id}."))
        .unwrap_or_default();
    let mode = info
        .mode
        .map(|m| format!(" Mode: {m}."))
        .unwrap_or_default();
    let model = info
        .model
        .map(|m| format!(" Model: {m}."))
        .unwrap_or_default();
    format!(
        "Agent: {state}. Harness: {}. Surface: {}.{session}{mode}{model} Approvals waiting: {}.",
        info.harness, info.chat_surface, info.pending_approvals
    )
}

#[cfg(test)]
mod text {
    use serde_json::json;
    use xmpp_agent_client::router::{Reason, Rejected};

    use super::*;

    fn option(id: &str, kind: &str) -> PermOption {
        PermOption {
            id: id.to_owned(),
            name: id.to_owned(),
            kind: kind.to_owned(),
        }
    }

    fn all_options() -> Vec<PermOption> {
        vec![
            option("ao", "allow_once"),
            option("aa", "allow_always"),
            option("ro", "reject_once"),
            option("ra", "reject_always"),
        ]
    }

    #[test]
    fn tool_line_should_show_execute_title_and_command_in_one_line() {
        let line = tool_line("execute", "Run shell", &json!({"command": "ls -la"}));
        assert!(line.starts_with("tool: "), "{line}");
        assert!(line.contains("ls -la"), "{line}");
        assert!(!line.contains('\n'), "{line}");
    }

    #[test]
    fn tool_line_should_redact_a_secret_in_the_input() {
        let line = tool_line(
            "execute",
            "Run curl",
            &json!({"command": "curl -H 'Authorization: Bearer abcdef0123456789xyz' https://example.org"}),
        );
        assert!(!line.contains("abcdef0123456789xyz"), "{line}");
    }

    #[test]
    fn tool_line_should_cut_a_long_input() {
        let line = tool_line("execute", "Run", &json!({"command": "x".repeat(2000)}));
        assert!(
            line.chars().count() <= TOOL_LINE_MAX_CHARS + "tool: ".len(),
            "{}",
            line.chars().count()
        );
    }

    #[test]
    fn tool_line_should_not_show_file_content_when_the_tool_edits_a_file() {
        let line = tool_line(
            "edit",
            "Write /home/user/a.txt",
            &json!({"file_path": "/home/user/a.txt", "content": "top secret body", "old_string": "also secret"}),
        );
        assert!(line.contains("Write /home/user/a.txt"), "{line}");
        assert!(!line.contains("top secret body"), "{line}");
        assert!(!line.contains("also secret"), "{line}");
    }

    #[test]
    fn tool_line_should_redact_and_cut_the_title_when_the_kind_is_other() {
        let title = format!(
            "Run curl -H 'Authorization: Bearer abcdef0123456789xyz' {}",
            "x".repeat(2000)
        );
        let line = tool_line("other", &title, &json!({"secret": "should-not-print"}));
        assert!(!line.contains("abcdef0123456789xyz"), "{line}");
        assert!(!line.contains("should-not-print"), "{line}");
        assert!(
            line.chars().count() <= TOOL_LINE_MAX_CHARS + "tool: ".len(),
            "{}",
            line.chars().count()
        );
    }

    #[test]
    fn turn_messages_should_return_the_text_when_the_turn_has_text() {
        assert_eq!(turn_messages("hello", "end_turn"), ["hello"]);
    }

    #[test]
    fn turn_messages_should_split_a_long_text_at_3000_characters() {
        let text = (0..600)
            .map(|n| format!("line {n} of the answer"))
            .collect::<Vec<_>>()
            .join("\n");
        let messages = turn_messages(&text, "end_turn");
        assert!(messages.len() > 1);
        assert!(messages.iter().all(|m| m.chars().count() <= 3000));
    }

    #[test]
    fn turn_messages_should_say_the_agent_stopped_when_the_turn_was_cancelled() {
        assert_eq!(turn_messages("", "cancelled"), ["Stopped."]);
        assert_eq!(
            turn_messages("partial", "cancelled"),
            ["partial", "Stopped."]
        );
    }

    #[test]
    fn turn_messages_should_say_so_when_a_finished_turn_had_no_text() {
        assert_eq!(
            turn_messages("  \n", "end_turn"),
            ["The agent finished without a message."]
        );
    }

    #[test]
    fn pick_option_should_prefer_once_over_always() {
        assert_eq!(pick_option(&all_options(), true), Some("ao".to_owned()));
        assert_eq!(pick_option(&all_options(), false), Some("ro".to_owned()));
    }

    #[test]
    fn pick_option_should_fall_back_to_reject_always_but_never_to_allow_always() {
        let options = vec![option("aa", "allow_always"), option("ra", "reject_always")];
        assert_eq!(pick_option(&options, true), None);
        assert_eq!(pick_option(&options, false), Some("ra".to_owned()));
    }

    #[test]
    fn turn_messages_should_report_a_failed_turn_when_the_stop_reason_is_an_error() {
        assert_eq!(
            turn_messages("", "error: model overloaded"),
            ["The turn failed: model overloaded"]
        );
        assert_eq!(
            turn_messages("partial", "error: boom"),
            ["partial", "The turn failed: boom"]
        );
    }

    #[test]
    fn turn_messages_should_redact_and_cut_the_error_of_a_failed_turn() {
        let reason = format!("error: bad token=abcdef123456 {}", "x".repeat(500));
        let messages = turn_messages("", &reason);
        assert!(!messages[0].contains("abcdef123456"), "{}", messages[0]);
        assert!(
            messages[0].chars().count() <= 220,
            "{}",
            messages[0].chars().count()
        );
    }

    #[test]
    fn display_tool_should_name_an_unnamed_tool() {
        assert_eq!(display_tool("touch a.txt"), "touch a.txt");
        assert_eq!(display_tool(""), "an unnamed tool");
        assert_eq!(display_tool("  "), "an unnamed tool");
    }

    #[test]
    fn pick_option_should_never_answer_with_the_opposite_kind() {
        let only_allow = vec![option("ao", "allow_once"), option("aa", "allow_always")];
        assert_eq!(pick_option(&only_allow, false), None);
        let only_reject = vec![option("ro", "reject_once"), option("ra", "reject_always")];
        assert_eq!(pick_option(&only_reject, true), None);
        assert_eq!(pick_option(&[], true), None);
        assert_eq!(pick_option(&[option("x", "something_else")], false), None);
    }

    #[test]
    fn blocked_prompt_should_name_the_tool_and_ask_for_independent_work() {
        let text = blocked_prompt("touch a.txt");
        assert!(text.contains("touch a.txt"), "{text}");
        assert!(text.contains("human"), "{text}");
        assert!(text.contains("independent"), "{text}");
    }

    #[test]
    fn denied_prompt_should_carry_the_tool_and_the_note() {
        let text = denied_prompt("touch a.txt", "too risky");
        assert!(
            text.contains("touch a.txt") && text.contains("too risky"),
            "{text}"
        );
    }

    fn rejected(reason: Reason, detail: &str, suggestions: &[&str]) -> Rejected {
        Rejected {
            reason,
            detail: detail.to_owned(),
            suggestions: suggestions.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn rejection_text_should_stay_silent_when_the_message_was_empty() {
        assert_eq!(rejection_text(&rejected(Reason::Empty, "", &[])), None);
    }

    #[test]
    fn rejection_text_should_suggest_commands_when_the_name_is_close() {
        let text = rejection_text(&rejected(Reason::Unknown, "stats", &["status", "start"]))
            .expect("a reply");
        assert!(
            text.contains("/stats") && text.contains("/status") && text.contains("/start"),
            "{text}"
        );
        assert!(!text.contains('\n'), "{text}");
    }

    #[test]
    fn rejection_text_should_point_to_help_when_nothing_is_close() {
        let text = rejection_text(&rejected(Reason::Unknown, "zzz", &[])).expect("a reply");
        assert!(text.contains("/zzz") && text.contains("/help"), "{text}");
        let bare = rejection_text(&rejected(Reason::Unknown, "", &[])).expect("a reply");
        assert_eq!(bare, "Unknown command. Send /help for the commands.");
    }

    #[test]
    fn rejection_text_should_say_the_command_needs_a_terminal_when_it_is_interactive() {
        let text = rejection_text(&rejected(Reason::Interactive, "doctor", &[])).expect("a reply");
        assert!(
            text.contains("/doctor") && text.contains("terminal"),
            "{text}"
        );
    }

    #[test]
    fn status_text_should_report_the_state() {
        let text = status_text(StatusInfo {
            running: true,
            busy: false,
            session_id: Some("fake-1"),
            pending_approvals: 2,
            harness: "generic",
            chat_surface: "wrapper",
            mode: Some("plan"),
            model: Some("sonnet"),
        });
        assert!(
            text.contains("running")
                && text.contains("idle")
                && text.contains("fake-1")
                && text.contains("generic")
                && text.contains("wrapper")
                && text.contains("plan")
                && text.contains("sonnet")
                && text.contains('2'),
            "{text}"
        );
        let busy = status_text(StatusInfo {
            running: true,
            busy: true,
            session_id: Some("fake-1"),
            pending_approvals: 0,
            harness: "stdio",
            chat_surface: "full",
            mode: None,
            model: None,
        });
        assert!(busy.contains("busy"), "{busy}");
        let stopped = status_text(StatusInfo {
            running: false,
            busy: false,
            session_id: None,
            pending_approvals: 0,
            harness: "stdio",
            chat_surface: "full",
            mode: None,
            model: None,
        });
        assert!(
            stopped.contains("stopped") && stopped.contains("/new"),
            "{stopped}"
        );
    }

    #[test]
    fn help_should_list_the_commands_of_this_version() {
        for command in [
            "/new", "/resume", "/mode", "/model", "/stop", "/status", "/help", "!", "//",
        ] {
            assert!(HELP.contains(command), "{command}");
        }
    }
}
