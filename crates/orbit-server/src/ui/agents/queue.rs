//! Pending text tasks live only for this server session. Dispatch uses normal launch checks.
use super::*;
pub(super) struct Waiting {
    id: Uuid,
    fields: super::super::Form,
    folder: PathBuf,
    failed: bool,
}
pub(super) fn list(agents: &Agents) -> Vec<Value> {
    agents
        .queue
        .lock()
        .unwrap()
        .iter()
        .map(|w| json!({"id":w.id,"failed":w.failed,"title":w.fields["prompt"].chars().take(44).collect::<String>()}))
        .collect()
}
pub(super) fn change(s: &Arc<AppState>, fields: &super::super::Form) -> Result<Value> {
    let mut q = s.agents.queue.lock().unwrap();
    let mut state = s.agents.state.lock().unwrap();
    if fields["action"] == "cancel-queued" {
        let id = Uuid::parse_str(fields.get("queued").context("Missing task")?)?;
        let i = q.iter().position(|w| w.id == id).context("Task already dispatched")?;
        q.remove(i);
        state.revision += 1;
        return Ok(json!({}));
    }
    let prompt = fields.get("prompt").context("Missing prompt")?;
    ensure!(
        !prompt.trim().is_empty() && prompt.len() <= 16000 && q.len() < 30,
        "Enter up to 16 KB. Queue holds 30 tasks."
    );
    let folder = PathBuf::from(fields.get("project").context("Choose a project")?);
    let provider = Provider::parse(fields.get("provider"))?;
    ensure!(
        state
            .projects
            .iter()
            .any(|p| p.enabled && p.path == folder && p.allowed.contains(&provider)),
        "Project or provider unavailable"
    );
    let id = Uuid::new_v4();
    let fields = fields
        .iter()
        .filter(|(k, _)| matches!(k.as_str(), "project" | "provider" | "mode" | "prompt"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    q.push(Waiting {
        id,
        folder,
        fields,
        failed: false,
    });
    state.revision += 1;
    let weak = Arc::downgrade(s);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let Some(s) = weak.upgrade() else { break };
            if dispatch(&s, id) {
                break;
            }
        }
    });
    Ok(json!({"queued":id}))
}
fn overlap(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}
fn dispatch(s: &Arc<AppState>, id: Uuid) -> bool {
    let mut q = s.agents.queue.lock().unwrap();
    let Some(i) = q.iter().position(|w| w.id == id) else {
        return true;
    };
    let folder = &q[i].folder;
    if q[..i].iter().any(|w| !w.failed && overlap(&w.folder, folder)) {
        return false;
    }
    {
        let state = s.agents.state.lock().unwrap();
        if state.active.len() >= 30
            || state
                .chats
                .iter()
                .any(|c| overlap(&c.project, folder) && state.active.get(&c.run).is_some_and(|a| a.writer))
        {
            return false;
        }
    }
    if launch_turn(s, &q[i].fields, Images::default()).is_err() {
        let mut state = s.agents.state.lock().unwrap();
        if state
            .chats
            .iter()
            .any(|c| overlap(&c.project, folder) && state.active.get(&c.run).is_some_and(|a| a.writer))
        {
            return false;
        }
        state.revision += 1;
        q[i].failed = true;
        return true;
    }
    q.remove(i);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn nested_writer_blocks_dispatch_and_cancel_discards_the_prompt() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/orbitbench")
            .unwrap();
        let s = Arc::new(AppState::new(
            pool,
            Uuid::new_v4(),
            "test".into(),
            "http://localhost",
            None,
        ));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let nested = path.join("web");
        std::fs::create_dir(&nested).unwrap();
        s.agents.state.lock().unwrap().projects = vec![Project::new(path.clone()), Project::new(nested.clone())];
        let mut fields = crate::ui::Form::from([
            ("action".into(), "queue".into()),
            ("mode".into(), "edit".into()),
            ("prompt".into(), "review".into()),
            ("project".into(), path.display().to_string()),
        ]);
        let (chat, _, _rx) = s.agents.launch(&fields).unwrap();
        fields.insert("project".into(), nested.display().to_string());
        let id = change(&s, &fields).unwrap()["queued"].as_str().unwrap().to_owned();
        assert!(!dispatch(&s, Uuid::parse_str(&id).unwrap()));
        fields.insert("action".into(), "cancel-queued".into());
        fields.insert("queued".into(), id);
        change(&s, &fields).unwrap();
        assert!(list(&s.agents).is_empty());
        s.agents.finish(chat.run, "Stopped", None);
    }
}
