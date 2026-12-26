use super::*;
use crate::ui::activity::Task;

impl Agents {
    pub(super) async fn register(&self, run: Uuid, pid: Option<u32>) {
        let Some(pid) = pid else { return };
        let Ok(bytes) = super::super::mac::run_helper(&["birth", &pid.to_string()]).await else {
            return;
        };
        if let Some(turn) = self.state.lock().unwrap().active.get_mut(&run) {
            turn.root = Some((pid as i32, String::from_utf8_lossy(&bytes).trim().into()));
        }
    }
    pub(crate) fn activity(&self) -> (Vec<Task>, Vec<(PathBuf, String)>) {
        let s = self.state.lock().unwrap();
        let projects = s
            .projects
            .iter()
            .filter(|p| p.enabled)
            .map(|p| (p.path.clone(), p.name.clone()))
            .collect();
        let mut tasks: Vec<_> = s
            .chats
            .iter()
            .filter_map(|c| {
                let a = s.active.get(&c.run)?;
                Some(Task {
                    id: c.id,
                    run: c.run,
                    root: a.root.clone(),
                    brain: s
                        .projects
                        .iter()
                        .find(|p| p.enabled && p.path == c.project)
                        .and_then(|p| p.brain),
                    project: s
                        .projects
                        .iter()
                        .find(|p| p.path == c.project)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| project_label(&c.project)),
                    provider: format!("{:?}", c.provider),
                    status: if a.pending.is_empty() {
                        c.status.clone()
                    } else {
                        "Approval".into()
                    },
                    since: a.since,
                    progress: a.progress,
                    rss: 0,
                    cpu: 0.,
                    count: 0,
                })
            })
            .collect();
        tasks.sort_by_key(|t| t.status != "Approval");
        (tasks, projects)
    }
    pub(crate) fn limits(&self) -> Vec<(String, u64)> {
        self.state
            .lock()
            .unwrap()
            .projects
            .iter()
            .filter(|p| p.enabled && p.budget_mib > 0)
            .map(|p| (p.name.clone(), p.budget_mib))
            .collect()
    }
    pub(crate) fn budget_alert(&self) {
        if let Some(p) = &self.push {
            p.notify(push::Alert::budget());
        }
    }
    pub(crate) fn pressure(&self) {
        if let Some(p) = &self.push {
            p.notify(push::Alert::pressure());
        }
    }
    pub(crate) fn preferences_file(&self) -> Option<PathBuf> {
        self.file.as_ref().map(|p| p.with_extension("activity.json"))
    }
    pub(crate) fn handoff(&self, id: Uuid) -> Option<(Option<Uuid>, PathBuf, String)> {
        let s = self.state.lock().unwrap();
        let c = s.chats.iter().find(|c| c.id == id)?;
        let p = s
            .projects
            .iter()
            .find(|p| p.enabled && p.path == c.project && p.allowed.contains(&c.provider))?;
        let draft = format!(
            "{} · {:?} · {}\n{}\n{}",
            p.name,
            c.provider,
            c.status,
            c.title,
            turn_summary(&c.events)
        );
        Some((p.brain, p.path.clone(), draft))
    }
}

// Only include the last turn. Shell arguments and tool payloads can contain secrets.
fn turn_summary(events: &[Event]) -> String {
    let Some(start) = events.iter().rposition(|e| e.kind == "You") else {
        return "Latest turn boundary unavailable. Verify changes and checks in the project.".into();
    };
    let events = &events[start + 1..];
    let mut text = String::new();
    for (label, kind) in [("Reported file changes", "Files"), ("Check commands", "Command")] {
        let mut entries: Vec<_> = events
            .iter()
            .rev()
            .filter(|e| e.kind == kind)
            .filter_map(|e| {
                if kind == "Files" {
                    return Some(e.text.chars().take(400).collect::<String>());
                }
                let (status, command) = e.text.split_once(" · ")?;
                let check = [
                    "cargo test",
                    "cargo clippy",
                    "cargo check",
                    "npm test",
                    "npm run test",
                    "pnpm test",
                    "pytest",
                    "python -m pytest",
                    "python3 -m pytest",
                    "go test",
                    "node --test",
                    "make test",
                    "swift test",
                ]
                .into_iter()
                .find(|name| {
                    command
                        .trim_start()
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))
                })?;
                let status = match status {
                    "completed" | "failed" | "declined" | "inProgress" | "running" => status,
                    _ => "unknown",
                };
                Some(format!("{check} · {status}"))
            })
            .take(10)
            .collect();
        entries.reverse();
        text += &format!(
            "\n{label} · latest recorded events\n{}\n",
            if entries.is_empty() {
                "No matching events recorded.".into()
            } else {
                entries.join("\n")
            }
        );
    }
    if let Some(reply) = events
        .iter()
        .rev()
        .find(|e| matches!(e.kind.as_str(), "Codex" | "Claude Code" | "Antigravity"))
    {
        text += &format!(
            "\nAgent report · verify results and next steps\n{}\n",
            reply.text.chars().take(3000).collect::<String>()
        );
    }
    text
}

#[test]
fn handoff_excludes_earlier_turns_arguments_and_tool_payloads() {
    let event = |kind: &str, text: &str| Event {
        kind: kind.into(),
        text: text.into(),
        item: None,
    };
    let events = [
        event("Files", "old.rs"),
        event("You", "request"),
        event("Files", "completed · new.rs"),
        event("Command", "failed · cargo test -- secret"),
        event("Tool", "private payload"),
        event("Codex", "Next step"),
    ];
    let summary = turn_summary(&events);
    assert!(summary.contains("new.rs") && summary.contains("cargo test · failed") && summary.contains("Next step"));
    assert!(!summary.contains("secret") && !summary.contains("private") && !summary.contains("old.rs"));
    assert!(!turn_summary(&events[2..]).contains("new.rs"));
}
