//! Pure readers of claude's session jsonl records and pane text, kept free of server types so fuzz/ can include them.

use serde_json::Value;

pub enum Rec {
    User(String),
    /// A queue record: can confirm a turn landed, but says nothing about whether claude is working.
    Queued(String),
    Assistant(String),
    /// Written by claude itself, not the model (`<synthetic>`): "No response requested." on a resume with no prior
    /// turn opens no turn, so it says nothing about work.
    Synthetic(String),
    /// A synthetic API or usage limit error. It ends the turn; claude 2.1.340 writes no turn_duration after it.
    ApiError(String),
    TurnEnd,
    Other,
}

pub fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub fn classify(v: &Value) -> Rec {
    if v["isSidechain"] == true {
        return Rec::Other;
    }
    match v["type"].as_str() {
        Some("user") if v["isMeta"] != true && v["isCompactSummary"] != true => {
            let text = text_of(&v["message"]["content"]);
            // Background task notices can be written after turn_duration, with no turn end to follow.
            let notice = v["origin"]["kind"] == "task-notification" || text.starts_with("<task-notification>");
            if notice || text.starts_with("<command-name>") || text.starts_with("<local-command") {
                Rec::Other
            } else {
                Rec::User(text)
            }
        }
        Some("queue-operation") => Rec::Queued(text_of(&v["content"])),
        Some("assistant") => {
            let text = text_of(&v["message"]["content"]);
            if v["isApiErrorMessage"] == true {
                Rec::ApiError(text)
            } else if v["message"]["model"] == "<synthetic>" {
                Rec::Synthetic(text)
            } else {
                Rec::Assistant(text)
            }
        }
        Some("system") if v["subtype"] == "turn_duration" => Rec::TurnEnd,
        _ => Rec::Other,
    }
}

/// Where a compaction cut the conversation, whoever triggered it; claude keeps writing the same jsonl after it.
pub fn is_boundary(v: &Value) -> bool {
    v["type"] == "system" && v["subtype"] == "compact_boundary"
}

/// What a local slash command printed, from its `<local-command-stdout>` or `<local-command-stderr>` user record,
/// with tags and terminal styling stripped.
pub fn command_output(v: &Value) -> Option<String> {
    if v["type"] != "user" || v["isSidechain"] == true {
        return None;
    }
    let text = text_of(&v["message"]["content"]);
    let body = text.strip_prefix("<local-command-")?.split_once('>')?.1;
    let body = body.split("</local-command-").next().unwrap_or_default();
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    Some(out.trim().to_string())
}

/// Typed turn text made safe for a bracketed paste: an ESC could end the paste early (ESC[201~) and turn the rest
/// into keystrokes, so every control char goes except newline and tab, with CR and CRLF becoming newline.
pub fn sanitize(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}

/// A record as the chat view shows it, `(from_user, text)`: typed or spoken turns (also those absorbed mid turn)
/// and assistant text, never tools, thinking, compaction summaries or background notices.
pub fn chat(v: &Value) -> Option<(bool, String)> {
    let a = &v["attachment"];
    let absorbed = v["type"] == "attachment" && a["type"] == "queued_command" && a["commandMode"] == "prompt";
    let (user, text) = match classify(v) {
        _ if absorbed && v["isSidechain"] != true => (true, text_of(&a["prompt"])),
        Rec::User(t) => (true, t),
        Rec::Assistant(t) | Rec::Synthetic(t) | Rec::ApiError(t) => (false, t),
        _ => return None,
    };
    let text: Vec<&str> =
        text.lines().filter(|l| !l.starts_with("<pasted_content") && !l.starts_with("</pasted_content")).collect();
    let text = text.join("\n").trim().to_string();
    (!text.is_empty() && !text.starts_with("[Request interrupted")).then_some((user, text))
}

/// What the bottom of a claude pane is showing. Only the bottom is read, so conversation text above a menu (which
/// may well say "permission") cannot change the verdict.
#[derive(PartialEq, Debug)]
pub enum Dialog {
    None,
    /// A tool approval menu. Every variant (Bash, Write, Edit, fetch) asks "Do you want to ...".
    Permission,
    /// The Remote Control activation banner, closed with Enter. It can return after a dropped connection.
    Banner,
    /// Any other menu (survey, promo, onboarding). These only show in the terminal and swallow pasted turns.
    Other,
    /// No recognized menu, but claude's input box is not on screen either: an unknown popup (which may well ask a
    /// permission), or claude still drawing. Nothing may be pasted or pressed until the box is back.
    Blocked,
}

impl Dialog {
    pub fn of(pane: &str) -> Dialog {
        let lines: Vec<&str> = pane.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(20)..].join("\n");
        if tail.contains("Enter/Esc to close") {
            Dialog::Banner
        } else if tail.contains("Esc to cancel") {
            if tail.contains("Do you want") { Dialog::Permission } else { Dialog::Other }
        } else if prompt_visible(&lines) {
            Dialog::None
        } else {
            Dialog::Blocked
        }
    }
}

/// Claude's input box is the bottom pair of full width rules with the `❯` prompt at column 0 right under the top
/// one; it stays up while claude works. Menus indent their `❯` cursor and replace the box.
fn prompt_visible(lines: &[&str]) -> bool {
    let rule = |l: &&str| l.starts_with("──");
    let mut rules = lines.iter().enumerate().filter(|(_, l)| rule(l)).map(|(i, _)| i).rev();
    let (Some(bottom), Some(top)) = (rules.next(), rules.next()) else { return false };
    bottom > top + 1 && lines[top + 1].starts_with('❯')
}

#[cfg(test)]
mod classify_tests {
    use super::{Rec, chat, classify, command_output, sanitize};
    use serde_json::json;

    #[test]
    fn records_after_turn_end_do_not_look_like_work() {
        let notice = json!({"type": "user", "origin": {"kind": "task-notification"},
            "message": {"content": "<task-notification>done</task-notification>"}});
        assert!(matches!(classify(&notice), Rec::Other));
        let dequeue = json!({"type": "queue-operation", "operation": "dequeue"});
        assert!(matches!(classify(&dequeue), Rec::Queued(_)));
        let turn = json!({"type": "user", "message": {"content": "hello"}});
        assert!(matches!(classify(&turn), Rec::User(_)));
    }

    #[test]
    fn synthetic_replies_stay_in_chat_but_are_not_model_work() {
        let resumed = json!({"type": "assistant", "message": {"model": "<synthetic>",
            "content": [{"type": "text", "text": "No response requested."}]}});
        assert!(matches!(classify(&resumed), Rec::Synthetic(_)));
        assert_eq!(chat(&resumed), Some((false, "No response requested.".into())));
        let limit = json!({"type": "assistant", "isApiErrorMessage": true, "message": {"model": "<synthetic>",
            "content": [{"type": "text", "text": "You've hit your limit"}]}});
        assert!(matches!(classify(&limit), Rec::ApiError(_)));
        assert_eq!(chat(&limit), Some((false, "You've hit your limit".into())));
        let reply = json!({"type": "assistant", "message": {"model": "claude-opus-5-5", "content": "hi"}});
        assert!(matches!(classify(&reply), Rec::Assistant(_)));
    }

    #[test]
    fn compaction_records_are_neither_turns_nor_chat() {
        let summary = json!({"type": "user", "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
            "message": {"content": "This session is being continued from a previous conversation."}});
        assert!(matches!(classify(&summary), Rec::Other));
        assert_eq!(chat(&summary), None);
        let done = json!({"type": "user", "message": {"content":
            "<local-command-stdout>\u{1b}[2mCompacted (ctrl+o to see full summary)\u{1b}[22m</local-command-stdout>"}});
        assert_eq!(command_output(&done).as_deref(), Some("Compacted (ctrl+o to see full summary)"));
        assert!(matches!(classify(&done), Rec::Other));
        let turn = json!({"type": "user", "message": {"content": "hello"}});
        assert_eq!(command_output(&turn), None);
    }

    #[test]
    fn sanitize_strips_paste_escapes_and_controls() {
        assert_eq!(sanitize("a\x1b[201~\x1b[2Jrm -rf\r\nb\rc\x7f\u{9b}d\te\x00"), "a[201~[2Jrm -rf\nb\ncd\te");
        assert_eq!(sanitize("\x1b\x07"), "");
    }

    #[test]
    fn chat_keeps_only_conversation_text() {
        let pasted = json!({"type": "user", "message": {"content": "\n<pasted_content id=\"1\">\nhi there\n</pasted_content id=\"1\">\n"}});
        assert_eq!(chat(&pasted), Some((true, "hi there".into())));
        let absorbed = json!({"type": "attachment", "attachment": {"type": "queued_command", "commandMode": "prompt", "prompt": "also this"}});
        assert_eq!(chat(&absorbed), Some((true, "also this".into())));
        let tool = json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}});
        let thinking = json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "hm"}]}});
        assert_eq!((chat(&tool), chat(&thinking)), (None, None));
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::Dialog;

    const RULE: &str = "────────────────────────────────────────────────────────────────────────────────";

    fn pane(body: &str) -> String {
        body.replace("{rule}", RULE)
    }

    #[test]
    fn classifies_menus() {
        let perm = "> run it\n Bash command\n   ls -la\n Do you want to proceed?\n > 1. Yes\n   2. No\n Esc to cancel";
        assert_eq!(Dialog::of(perm), Dialog::Permission);
        let survey = "> asked about permission earlier\n How is Claude doing this session? (optional)\n 1: Bad  2: Fine  3: Good  0: Dismiss\n Esc to cancel";
        assert_eq!(Dialog::of(survey), Dialog::Other);
        assert_eq!(Dialog::of("Remote Control is active\n Enter/Esc to close"), Dialog::Banner);
    }

    #[test]
    fn input_box_means_ready_even_while_working() {
        let idle = pane(
            "● The browser tools are ready.\n✻ Sautéed for 2s · done 8:28 AM\n{rule}\n❯\u{a0}\n{rule}\n  ⏵⏵ auto mode on (shift+tab to cycle)",
        );
        assert_eq!(Dialog::of(&idle), Dialog::None);
        let working = pane(
            "❯ add logging\n✻ Waiting for 2 background agents to finish\n\n{rule}\n❯\u{a0}\n{rule}\n  ⏵⏵ auto mode on · ↓ to manage\n  ● main\n  ◯ general-purpose  Running cargo test suite\n  ◯ general-purpose  Fixing the popup",
        );
        assert_eq!(Dialog::of(&working), Dialog::None);
        let typed = pane("{rule}\n❯ half a thought\n  that wraps\n{rule}\n  ⏵⏵ auto mode on");
        assert_eq!(Dialog::of(&typed), Dialog::None);
        let survey_above_box = pane(
            "● How is Claude doing this session? (optional)\n  1: Bad    2: Fine   3: Good   0: Dismiss\n{rule}\n❯\u{a0}\n{rule}\n  ⏵⏵ auto mode on",
        );
        assert_eq!(Dialog::of(&survey_above_box), Dialog::None);
    }

    #[test]
    fn anything_else_over_the_prompt_blocks() {
        let popup = pane(
            "{rule}\n Teach auto mode about your environment?\n\n Auto mode works best when it knows your repos and tools.\n ❯ [x] Scan this project\n   [ ] Include shell history\n\n Enter to confirm · esc to cancel",
        );
        assert_eq!(Dialog::of(&popup), Dialog::Blocked);
        let history_only =
            pane("❯ an old turn\n● an old reply\n{rule}\n Unknown question\n ❯ 1. Yes\n   2. No\n{rule}");
        assert_eq!(Dialog::of(&history_only), Dialog::Blocked);
        assert_eq!(Dialog::of(""), Dialog::Blocked);
        assert_eq!(Dialog::of("> hello\n esc to interrupt"), Dialog::Blocked);
    }
}
