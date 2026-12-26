//! What the rest of Orbit shows about agents: requests to answer, sessions running now and tasks
//! to pick up again.
use super::*;
use crate::ui::approvals::Ask;
use discover::Phase;

pub(in crate::ui) struct Running {
    pub title: String,
    /// "Codex · Orbit", with the program that holds it.
    pub place: String,
    pub since: i64,
    /// Waiting for an answer that only the program holding it can take.
    pub waiting: bool,
    /// The Orbit task, when there is one.
    pub task: Option<Uuid>,
}

impl Provider {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::Antigravity => "Antigravity",
        }
    }
}

impl Agents {
    /// Every request waiting in a turn that Orbit runs, oldest turn first.
    pub(in crate::ui) fn asks(&self) -> Vec<Ask> {
        let state = self.state.lock().unwrap();
        let mut turns: Vec<_> = state
            .chats
            .iter()
            .filter_map(|c| Some((c, state.active.get(&c.run)?)))
            .collect();
        turns.sort_by_key(|(_, a)| a.since);
        turns
            .into_iter()
            .flat_map(|(c, a)| {
                let project = state.project_name(&c.project);
                a.pending.iter().map(move |p| {
                    Ask::from_turn(p.id, (c.id, c.run), c.provider.label(), &project, &p.kind, &p.details)
                })
            })
            .collect()
    }

    /// Answer one request. The turn's own checks decide whether it is still in time.
    pub(in crate::ui) fn answer(&self, fields: &crate::ui::Form) -> Result<bool> {
        let approve = match fields.get("action").map(String::as_str) {
            Some("approve") => true,
            Some("decline") => false,
            _ => anyhow::bail!("Choose Approve or Deny."),
        };
        self.state.lock().unwrap().control(fields)?;
        Ok(approve)
    }

    /// Sessions working or waiting now. Sessions other programs hold come from a Mac scan no older
    /// than `scan`; `None` lists only Orbit's own, without touching the Mac.
    pub(in crate::ui) async fn running(&self, scan: Option<std::time::Duration>) -> Vec<Running> {
        let scan = match scan {
            Some(age) => Some(self.scan(age).await),
            None => None,
        };
        let state = self.state.lock().unwrap();
        let mut sessions: Vec<_> = state
            .chats
            .iter()
            .filter_map(|c| {
                let active = state.active.get(&c.run)?;
                Some(Running {
                    title: c.title.clone(),
                    place: format!("{} · {}", c.provider.label(), state.project_name(&c.project)),
                    since: active.since,
                    waiting: false,
                    task: Some(c.id),
                })
            })
            .collect();
        for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
            let held = scan.as_ref().and_then(|s| s.of(provider)).into_iter().flatten();
            for live in held.filter(|l| state.external(provider, l)) {
                if !matches!(live.phase, Phase::Working | Phase::Waiting) {
                    continue;
                }
                sessions.push(Running {
                    title: live.title.clone(),
                    place: format!("{} · in {}", provider.label(), live.host),
                    since: live.since,
                    waiting: live.phase == Phase::Waiting,
                    task: None,
                });
            }
        }
        sessions.sort_by_key(|s| (!s.waiting, s.since));
        sessions
    }

    /// The latest finished tasks: id, title, and where and when.
    pub(in crate::ui) fn recent(&self, limit: usize) -> Vec<(Uuid, String, String)> {
        let state = self.state.lock().unwrap();
        let mut chats: Vec<_> = state
            .chats
            .iter()
            .filter(|c| !state.active.contains_key(&c.run))
            .collect();
        chats.sort_by_key(|c| std::cmp::Reverse(c.updated));
        chats
            .into_iter()
            .take(limit)
            .map(|c| {
                let place = format!(
                    "{} · {} · {}",
                    c.provider.label(),
                    state.project_name(&c.project),
                    c.status
                );
                (c.id, c.title.clone(), place)
            })
            .collect()
    }

    /// How many folders agents may work in.
    pub(in crate::ui) fn folder_count(&self) -> usize {
        self.state.lock().unwrap().projects.iter().filter(|p| p.enabled).count()
    }
}

impl Registry {
    fn project_name(&self, path: &std::path::Path) -> String {
        self.projects
            .iter()
            .find(|p| p.path == path)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| project_label(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requests_are_listed_once_and_answered_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let agents = Agents::default();
        agents.state.lock().unwrap().projects.push(Project::new(path.clone()));
        let mut task = crate::ui::Form::from([("prompt".into(), "Test".into())]);
        task.insert("project".into(), path.to_string_lossy().into_owned());
        let (chat, _, mut rx) = agents.launch(&task).unwrap();
        let id = Uuid::new_v4();
        agents.update(chat.run, |_, pending| {
            pending.push(Approval {
                lifetime: Default::default(),
                id,
                kind: "Run command".into(),
                details: r#"{"command":"ls"}"#.into(),
                request: json!(7),
            })
        });
        assert_eq!(agents.asks().len(), 1);
        assert_eq!(agents.running(None).await.len(), 1);
        assert!(agents.recent(3).is_empty());

        let mut fields = crate::ui::Form::from([
            ("run".into(), chat.run.to_string()),
            ("approval".into(), id.to_string()),
        ]);
        // Only the two answers are accepted here, never another turn control.
        for action in ["stop", "send", ""] {
            fields.insert("action".into(), action.into());
            assert!(agents.answer(&fields).is_err());
        }
        assert_eq!(agents.asks().len(), 1);
        fields.insert("action".into(), "decline".into());
        assert!(!agents.answer(&fields).unwrap());
        assert!(matches!(rx.try_recv().unwrap(), Control::Decide(v, false) if v == json!(7)));
        assert!(agents.asks().is_empty() && agents.answer(&fields).is_err());
    }
}
