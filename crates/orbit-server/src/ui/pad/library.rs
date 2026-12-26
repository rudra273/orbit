//! Explicitly saved, project-scoped drafts, separate from Brain evidence and model context.
use super::*;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path as FilePath, sync::Mutex};

static LOCK: Mutex<()> = Mutex::new(());
#[derive(Serialize, Deserialize)]
struct Entry {
    id: Uuid,
    project: Option<Uuid>,
    saved: i64,
    favorite: bool,
    draft: String,
}

pub(super) fn handle(s: &AppState, f: &Form, project: Option<Uuid>) -> Result<String, &'static str> {
    let path = s
        .agents
        .preferences_file()
        .ok_or("Local storage unavailable")?
        .with_extension("prompts.json");
    edit(&path, f, project).map_err(|_| "Unable to update saved prompts. Check storage or refresh the list.")
}

fn edit(path: &FilePath, f: &Form, project: Option<Uuid>) -> anyhow::Result<String> {
    let _guard = LOCK.lock().map_err(|_| anyhow::anyhow!("storage busy"))?;
    let mut entries: Vec<Entry> = if path.try_exists()? {
        serde_json::from_reader(fs::File::open(path)?)?
    } else {
        vec![]
    };
    let action = f["action"].as_str();
    match action {
        "library" => {}
        "bookmark" => {
            let draft = redact_secrets(f.get("draft").map_or("", |v| v.trim())).0;
            anyhow::ensure!(!draft.is_empty() && draft.chars().count() <= 16000 && entries.len() < 500);
            let id = Uuid::new_v4();
            entries.insert(
                0,
                Entry {
                    id,
                    project,
                    saved: chrono::Utc::now().timestamp(),
                    favorite: false,
                    draft,
                },
            );
        }
        "favorite" | "remove" => {
            let id = Uuid::parse_str(f.get("id").map_or("", String::as_str))?;
            let Some(i) = entries.iter().position(|e| e.id == id && e.project == project) else {
                anyhow::bail!("Missing prompt")
            };
            if action == "remove" {
                entries.remove(i);
            } else {
                entries[i].favorite = !entries[i].favorite;
            }
        }
        _ => anyhow::bail!("Unknown action"),
    }
    if action != "library" {
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &entries)?;
        tmp.persist(path)?;
    }
    entries.retain(|e| e.project == project);
    entries.sort_by_key(|e| !e.favorite);
    Ok(serde_json::to_string(&entries)?)
}

#[test]
fn saved_drafts_follow_project_and_cannot_be_deleted_from_another() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("prompts");
    let a = Some(Uuid::new_v4());
    let mut f = Form::from([
        ("action".into(), "bookmark".into()),
        ("draft".into(), "check this".into()),
    ]);
    let list: Vec<Entry> = serde_json::from_str(&edit(&file, &f, a).unwrap()).unwrap();
    f.insert("id".into(), list[0].id.to_string());
    f.insert("action".into(), "favorite".into());
    assert!(edit(&file, &f, a).unwrap().contains("\"favorite\":true"));
    f.insert("action".into(), "library".into());
    assert_eq!(edit(&file, &f, None).unwrap(), "[]");
    f.insert("action".into(), "remove".into());
    assert!(edit(&file, &f, None).is_err());
    assert_eq!(edit(&file, &f, a).unwrap(), "[]");
}
