//! One shape for every request an agent makes, whichever way it reached Orbit, and the sheet that
//! answers it.
//!
//! This is presentation only. The turn or hook that asked still decides whether an answer is in
//! time, and a request nobody answers is never approved.

use super::{
    icons,
    kit::{self, Opens, Row},
    mac::Permission,
    page::esc,
};
use serde_json::Value;
use uuid::Uuid;

/// What a turn can ask for, most telling first. The summary shows one of them.
const EFFECTS: [&str; 6] = [
    "command",
    "changes",
    "permissions",
    "additionalPermissions",
    "networkApprovalContext",
    "grantRoot",
];

pub(super) struct Ask {
    pub id: Uuid,
    /// "Codex", "Claude Code" or "Antigravity".
    pub agent: String,
    pub project: String,
    /// What it wants, in a few words.
    pub kind: String,
    pub reason: Option<String>,
    pub folder: Option<String>,
    /// A folder it asks to change anything in.
    pub root: Option<String>,
    /// The exact command or change. Empty when only the full request says.
    pub effect: String,
    /// Everything the agent sent.
    pub full: String,
    /// The full request says something the summary cannot.
    pub show_full: bool,
    /// Seconds left, for requests that expire on their own.
    pub seconds: Option<u64>,
    pub approve_label: &'static str,
    pub answer: Answer,
}

/// Where an answer goes.
pub(super) enum Answer {
    /// A turn Orbit runs: the task and its current turn.
    Turn { chat: Uuid, run: Uuid },
    /// A Codex hook waiting on the Mac.
    Hook,
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

impl Ask {
    /// Reads the parts worth showing out of a turn's request details.
    pub(super) fn from_turn(
        id: Uuid,
        (chat, run): (Uuid, Uuid),
        agent: &str,
        project: &str,
        kind: &str,
        details: &str,
    ) -> Self {
        let request: Value = serde_json::from_str(details).unwrap_or_default();
        let text = |key: &str| request[key].as_str().filter(|v| !v.is_empty()).map(str::to_owned);
        let asks = EFFECTS.iter().filter(|key| !request[**key].is_null()).count();
        let effect = text("command").unwrap_or_else(|| {
            EFFECTS
                .iter()
                .map(|key| &request[*key])
                .find(|v| !v.is_null())
                .map(pretty)
                .unwrap_or_default()
        });
        Self {
            id,
            agent: agent.into(),
            project: project.into(),
            kind: kind.strip_prefix(&format!("{agent} · ")).unwrap_or(kind).into(),
            reason: text("reason"),
            folder: text("cwd"),
            root: text("grantRoot"),
            show_full: effect.is_empty() || asks > 1 || !request["networkApprovalContext"].is_null(),
            effect,
            full: details.into(),
            seconds: None,
            approve_label: if request["permissions"].is_null() {
                "Approve"
            } else {
                "Approve for this turn"
            },
            answer: Answer::Turn { chat, run },
        }
    }

    pub(super) fn from_hook(id: Uuid, request: &Permission, seconds: u64) -> Self {
        let command = request.tool_input["command"].as_str().map(str::to_owned);
        let folder = request.cwd.trim_end_matches('/');
        // Anything sent beside the command, such as wider access, must be seen before approving.
        let more = command.is_some()
            && request
                .tool_input
                .as_object()
                .is_some_and(|input| input.iter().any(|(key, value)| key != "command" && !value.is_null()));
        Self {
            id,
            agent: "Codex".into(),
            project: folder.rsplit('/').next().unwrap_or(folder).into(),
            kind: format!("Use {}", request.tool_name),
            reason: None,
            folder: Some(request.cwd.clone()),
            root: None,
            effect: command.unwrap_or_else(|| pretty(&request.tool_input)),
            full: pretty(&serde_json::json!({
                "session": request.session_id, "tool": request.tool_name, "input": request.tool_input,
            })),
            show_full: more,
            seconds: Some(seconds),
            approve_label: "Approve",
            answer: Answer::Hook,
        }
    }

    fn sheet_id(&self) -> String {
        format!("ask-{}", self.id.simple())
    }

    /// The line in a list of requests. It opens the sheet and answers nothing itself.
    pub(super) fn row(&self) -> String {
        let first = self.effect.lines().next().unwrap_or_default();
        let effect: String = first.chars().take(90).collect();
        let about = [
            self.project.as_str(),
            if effect.starts_with(['{', '[']) { "" } else { &effect },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        Row {
            icon: icons::ALERT,
            title: &format!("{}: {}", self.agent, self.kind),
            support: &about,
            trailing: "<span class=\"row-cta\">Review</span>",
            opens: Opens::Sheet(&self.sheet_id()),
        }
        .html()
    }

    /// The full request with Deny and Approve. `home` sends the answer back to Home; otherwise a
    /// hook's answer returns to Mac, the only page a limited phone session can open.
    pub(super) fn sheet(&self, csrf: &str, home: bool) -> String {
        let fact = |label: &str, value: &str| format!("<div><dt>{label}</dt><dd>{}</dd></div>", esc(value));
        let mut facts = fact("Agent", &self.agent) + &fact("Project", &self.project);
        if let Some(folder) = &self.folder {
            facts += &fact("Folder", folder);
        }
        if let Some(root) = &self.root {
            facts += &fact("Asks to change anything in", root);
        }
        let effect = if self.effect.is_empty() {
            String::new()
        } else {
            format!("<pre class=ask-effect tabindex=0>{}</pre>", esc(&self.effect))
        };
        let expiry = self.seconds.map_or(String::new(), |s| {
            if home {
                format!("<p class=ask-expiry data-seconds={s}>Denied automatically in {s} seconds.</p>")
            } else {
                // Mac has no script to count down with, so it names the moment instead.
                let at = chrono::Local::now() + std::time::Duration::from_secs(s);
                format!(
                    "<p class=ask-expiry>Denied automatically at {} on the Mac’s clock.</p>",
                    at.format("%H:%M:%S")
                )
            }
        });
        let (action, hidden, deny, approve, link) = match self.answer {
            Answer::Turn { chat, run } => (
                "/ui/home/approval".to_string(),
                format!(
                    "<input type=hidden name=run value=\"{run}\"><input type=hidden name=approval value=\"{}\">",
                    self.id
                ),
                "name=action value=decline",
                "name=action value=approve",
                format!("<a class=\"button btn-ghost\" href=\"/ui/agents?id={chat}\">Open task</a>"),
            ),
            Answer::Hook => (
                format!("/ui/mac/decision/{}", self.id),
                if home {
                    "<input type=hidden name=return value=home>".into()
                } else {
                    String::new()
                },
                "name=decision value=deny",
                "name=decision value=allow",
                String::new(),
            ),
        };
        kit::sheet(
            &self.sheet_id(),
            &self.kind,
            &format!(
                "<p class=ask-reason>{}</p><dl class=ask-facts>{facts}</dl>{effect}{expiry}\
                 <details{}><summary>Full request</summary><pre>{}</pre></details>\
                 <form method=post action=\"{action}\" class=sheet-actions><input type=hidden name=csrf value=\"{}\">{hidden}\
                 {link}<button class=secondary {deny}>Deny</button><button {approve}>{}</button></form>",
                esc(self
                    .reason
                    .as_deref()
                    .unwrap_or("Check the exact request before you approve it.")),
                if self.show_full { " open" } else { "" },
                esc(&self.full),
                esc(csrf),
                self.approve_label,
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(details: &str) -> Ask {
        let ids = (Uuid::from_u128(1), Uuid::from_u128(2));
        Ask::from_turn(Uuid::from_u128(3), ids, "Codex", "Alpha", "Run command", details)
    }

    #[test]
    fn a_sheet_shows_the_exact_request_and_denies_first() {
        let ask = turn(r#"{"command":"rm -rf <dir>","cwd":"/mac/a","reason":"Clean up"}"#);
        let html = ask.sheet("to\"ken", true);
        assert!(html.contains("rm -rf &lt;dir&gt;") && !html.contains("<dir>"));
        assert!(html.contains("/mac/a") && html.contains("Clean up") && html.contains("to&quot;ken"));
        // The first submit button is what Enter presses.
        assert!(html.find("value=decline").unwrap() < html.find("value=approve").unwrap());
        assert!(!ask.row().contains("value=approve"), "a row never answers");
    }

    #[test]
    fn requests_that_a_summary_cannot_describe_open_in_full() {
        assert!(turn(r#"{"itemId":"x"}"#).sheet("t", true).contains("<details open>"));
        let network = turn(r#"{"command":"curl x","networkApprovalContext":{"host":"x"}}"#);
        assert!(network.sheet("t", true).contains("<details open>"));
        let wider = turn(r#"{"command":"ls","additionalPermissions":{"network":true}}"#);
        assert!(wider.sheet("t", true).contains("<details open>"));
        assert!(!turn(r#"{"command":"ls"}"#).show_full);
        let root = turn(r#"{"cwd":"/a","changes":["one file"],"grantRoot":"/a/b"}"#).sheet("t", true);
        assert!(root.contains("<details open>") && root.contains("Asks to change anything in</dt><dd>/a/b"));
        let hook = |input| {
            let request = serde_json::json!({"hook_event_name": "PermissionRequest", "cwd": "/a/b",
                "session_id": "s", "tool_name": "Bash", "tool_input": input});
            Ask::from_hook(Uuid::from_u128(3), &serde_json::from_value(request).unwrap(), 9).show_full
        };
        assert!(hook(
            serde_json::json!({"command": "ls", "sandbox_permissions": "require_escalated"})
        ));
        assert!(!hook(serde_json::json!({"command": "ls"})));
        assert!(turn(r#"{"command":["a","b c"]}"#).effect.contains("\"b c\""));
        assert!(
            turn(r#"{"permissions":{"write":["/x"]}}"#)
                .sheet("t", true)
                .contains("Approve for this turn")
        );
    }
}
