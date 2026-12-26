//! Per-Mac project settings. Existing environment entries are seeds; removing
//! a project disables its path without touching the folder or its history.
use super::*;
use axum::response::Redirect;
use std::path::Path;

const PROVIDERS: [(Provider, &str, &str); 3] = [
    (Provider::Codex, "codex", "Codex"),
    (Provider::Claude, "claude", "Claude Code"),
    (Provider::Antigravity, "antigravity", "Antigravity"),
];

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Project {
    pub path: PathBuf,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub(super) services: String,
    #[serde(default)]
    pub(super) budget_mib: u64,
    #[serde(default)]
    pub brain: Option<Uuid>,
    pub allowed: Vec<Provider>,
    default: Provider,
    edit: bool,
    seeded: bool,
}

impl Project {
    pub fn new(path: PathBuf) -> Self {
        Self {
            name: project_label(&path),
            path,
            enabled: true,
            brain: None,
            services: String::new(),
            budget_mib: 0,
            allowed: PROVIDERS.map(|p| p.0).to_vec(),
            default: Provider::Codex,
            edit: false,
            seeded: false,
        }
    }
}

fn settings_path(file: &Path) -> PathBuf {
    file.with_extension("projects.json")
}

pub(super) fn load(file: &Path, home: &Path, paths: impl Iterator<Item = PathBuf>) -> Result<Vec<Project>> {
    let settings = settings_path(file);
    let mut projects: Vec<Project> = if settings.try_exists()? {
        serde_json::from_reader(std::fs::File::open(settings)?)?
    } else {
        vec![]
    };
    let mut seeds = vec![];
    for path in paths {
        ensure!(path.is_absolute(), "Expected an absolute project path");
        let path = path.canonicalize().unwrap_or(path);
        ensure!(
            path.parent().is_some() && path != home,
            "Choose individual project folders"
        );
        seeds.push(path.clone());
        if !projects.iter().any(|p| p.path == path) {
            let mut project = Project::new(path);
            project.seeded = true;
            projects.push(project);
        }
    }
    projects.retain(|p| !p.seeded || seeds.contains(&p.path));
    Ok(projects)
}

fn directory(raw: &str, home: &Path, local: bool) -> Result<PathBuf> {
    let path = raw
        .strip_prefix("~/")
        .map(|rest| home.join(rest))
        .unwrap_or_else(|| PathBuf::from(raw));
    ensure!(
        path.is_absolute(),
        "Enter an absolute Mac folder or a path starting with ~/."
    );
    let path = path.canonicalize().context("Choose an existing folder on the Mac")?;
    ensure!(
        path.is_dir()
            && path.parent().is_some()
            && path != home
            && !home.starts_with(&path)
            && path != home.join("projects"),
        "Choose an individual project folder."
    );
    if !local {
        let root = home.join("projects");
        ensure!(
            path.starts_with(&root) && root.canonicalize().ok().as_ref() == Some(&root),
            "On mobile, choose a folder inside ~/projects. Add other paths from Orbit on the Mac."
        );
    }
    Ok(path)
}

impl Agents {
    fn manage(&self, fields: &super::super::Form, local: bool) -> Result<()> {
        let action = fields.get("action").context("Missing action")?.as_str();
        if action == "bulk" {
            let mut state = self.state.lock().unwrap();
            let mut next = state.projects.clone();
            let root = self.home.join("projects");
            let mut count = 0;
            for (_, raw) in fields.iter().filter(|(k, _)| k.starts_with("folder-")) {
                let path = directory(raw, &self.home, false)?;
                ensure!(
                    path.parent() == Some(root.as_path())
                        && path.to_str() == Some(raw.as_str())
                        && path.join(".git").exists(),
                    "Repository changed. Refresh Projects and try again."
                );
                let mut project = Project::new(path.clone());
                if let Some(i) = next.iter().position(|p| p.path == path) {
                    ensure!(!next[i].enabled, "Project already enabled. Refresh Projects.");
                    project.seeded = next.remove(i).seeded;
                }
                ensure!(
                    !next
                        .iter()
                        .any(|p| p.enabled && p.name.eq_ignore_ascii_case(&project.name)),
                    "Duplicate project name. Use Add project to choose another name."
                );
                next.push(project);
                count += 1;
            }
            ensure!(count > 0, "Select at least one repository.");
            return self.save_projects(&mut state, next);
        }
        let raw = fields.get("path").context("Choose a project folder")?.trim();
        let mut state = self.state.lock().unwrap();
        let mut next = state.projects.clone();
        let path = if action == "add" {
            directory(raw, &self.home, local)?
        } else {
            PathBuf::from(raw)
        };
        ensure!(
            !state
                .chats
                .iter()
                .any(|c| c.project == path && state.active.contains_key(&c.run)),
            "Wait for this project's running tasks to finish before changing it."
        );
        let index = next.iter().position(|p| p.path == path);
        let mut project = match (action, index) {
            ("add", None) => Project::new(path),
            ("add", Some(i)) if !next[i].enabled => next[i].clone(),
            ("add", _) => anyhow::bail!("This folder is already enabled."),
            ("save" | "remove", Some(i)) if next[i].enabled => next[i].clone(),
            _ => anyhow::bail!("Project unavailable. Refresh the page."),
        };
        project.enabled = action != "remove";
        if project.enabled {
            let name = fields.get("name").map(|s| s.trim()).unwrap_or_default();
            ensure!(
                name.chars().count() <= 64 && !name.chars().any(char::is_control),
                "Choose a shorter project name."
            );
            project.name = if name.is_empty() {
                project_label(&project.path)
            } else {
                name.into()
            };
            ensure!(
                !next
                    .iter()
                    .any(|p| p.enabled && p.path != project.path && p.name.eq_ignore_ascii_case(&project.name)),
                "Choose a unique project name."
            );
            if let Some(limit) = fields.get("budget_mib") {
                let mib = limit.parse::<u64>().context("Enter a RAM threshold in MiB.")?;
                ensure!(mib <= 16777216, "RAM threshold too large");
                project.budget_mib = mib;
            }
            if let Some(services) = fields.get("services") {
                ensure!(
                    services.len() <= 512 && services.chars().all(|c| c.is_alphanumeric() || " ,-_.".contains(c)),
                    "Use comma-separated service names, without commands or credentials."
                );
                project.services = services.trim().into();
            }
            if let Some(brain) = fields.get("brain") {
                project.brain = if brain.is_empty() {
                    None
                } else {
                    Some(Uuid::parse_str(brain)?)
                };
            }
            project.default = Provider::parse(fields.get("provider"))?;
            project.edit = fields.get("mode").is_some_and(|v| v == "edit");
            project.allowed = PROVIDERS
                .iter()
                .filter(|(_, key, _)| fields.contains_key(*key))
                .map(|(provider, _, _)| *provider)
                .collect();
            ensure!(
                project.allowed.contains(&project.default),
                "Select the default agent under Allowed agents."
            );
        }
        if let Some(i) = index {
            next[i] = project;
        } else {
            next.push(project);
        }
        self.save_projects(&mut state, next)
    }

    fn save_projects(&self, state: &mut Registry, next: Vec<Project>) -> Result<()> {
        let settings = settings_path(self.file.as_ref().context("Project storage is unavailable")?);
        let dir = settings.parent().context("Invalid settings folder")?;
        std::fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, &next)?;
        temp.persist(settings)?;
        state.projects = next;
        state.revision += 1;
        Ok(())
    }
}

pub(super) async fn change(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    if !session.fresh {
        return super::super::security::verify();
    }
    if let Some(link) = fields.get("brain").filter(|v| !v.is_empty())
        && !s
            .memory
            .projects()
            .await
            .is_ok_and(|list| list.iter().any(|(id, _)| id.to_string() == *link))
    {
        return super::super::failure(StatusCode::BAD_REQUEST, "Unknown Brain project.");
    }
    match s.agents.manage(&fields, super::super::security::local(&headers)) {
        Ok(()) => Redirect::to("/ui/settings/projects").into_response(),
        Err(e) => super::super::failure(StatusCode::CONFLICT, &e.to_string()),
    }
}

fn controls(project: &Project, csrf: &str, add: bool, brain: &[(Uuid, String)]) -> String {
    let mut links = String::from("<option value=''>No link</option>");
    for (id, label) in brain {
        let selected = if project.brain == Some(*id) { " selected" } else { "" };
        links += &format!("<option value='{id}'{selected}>{}</option>", esc(label));
    }
    let mut choices = String::new();
    let mut allowed = String::new();
    for (provider, key, label) in PROVIDERS {
        let selected = if project.default == provider { " selected" } else { "" };
        let checked = if project.allowed.contains(&provider) {
            " checked"
        } else {
            ""
        };
        choices += &format!("<option value={key}{selected}>{label}</option>");
        allowed += &format!("<label><input type=checkbox name={key}{checked}> {label}</label>");
    }
    let path = esc(&project.path.to_string_lossy());
    let name = esc(&project.name);
    let budget = project.budget_mib;
    let services = esc(&project.services);
    let folder = if add {
        "<label class=field>Mac folder<input name=path list=project-folders placeholder='~/projects/my-app' required autocomplete=off></label>".to_string()
    } else {
        format!("<input type=hidden name=path value=\"{path}\">")
    };
    let edit = if project.edit { " selected" } else { "" };
    let buttons = if add {
        "<button name=action value=add>Add project</button>"
    } else {
        "<button name=action value=save>Save changes</button><button class=secondary name=action value=remove formnovalidate>Remove from Orbit</button>"
    };
    format!("<form class=form-stack method=post><input type=hidden name=csrf value=\"{csrf}\">{folder}
        <label class=field>Project name<input name=name maxlength=64 placeholder='Use folder name' value=\"{name}\"></label>
        <label class=field>RAM alert threshold in MiB (0 disables)<input type=number min=0 max=16777216 required name=budget_mib value={budget}></label>
        <label class=field>Development services<input name=services maxlength=512 placeholder='api, web, redis' value=\"{services}\"></label>
        <label class=field>Brain project for Prompt Pad and scoped agent metrics<select name=brain>{links}</select></label>
        <div>Allowed agents<div class=actions>{allowed}</div></div>
        <label class=field>Default agent<select name=provider>{choices}</select></label>
        <label class=field>Default mode<select name=mode><option value=read>Read only · Review for Antigravity</option>
        <option value=edit{edit}>Write · Review edits for Claude</option></select></label>
        <div class=actions>{buttons}</div></form>")
}

pub(super) async fn screen(State(s): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&s, &headers).await else {
        return to_login();
    };
    let csrf = esc(&session.csrf);
    let mut body=String::from("<header class=page-head><div class=page-head-main><p class=eyebrow>Settings</p><h1>Projects</h1>
        <p class=lede>Choose folders on your Mac for coding agents. Changes apply to all owner devices. Removing a project keeps its files and history.</p></div>
        <a class='button secondary' href='/ui/agents?new'>New task</a></header><div class=form-stack>");
    if !session.fresh {
        body += "<p class=callout><a href='/ui/login?verify=projects'>Verify your identity</a> before changing project access.</p>";
    }
    let brain = match s.memory.projects().await {
        Ok(v) => v,
        Err(_) => {
            return super::super::failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not load Brain project links. Retry shortly.",
            );
        }
    };
    let projects = {
        let state = s.agents.state.lock().unwrap();
        for p in state.projects.iter().filter(|p| p.enabled) {
            let count = state
                .chats
                .iter()
                .filter(|c| c.project == p.path && state.active.contains_key(&c.run))
                .count();
            let status = if count == 0 {
                "Manage".to_string()
            } else {
                format!("{count} running")
            };
            let details = if count == 0 {
                let mut details = controls(p, &csrf, false, &brain);
                if !p.services.is_empty() {
                    details += &format!(
                        "<form method=post action='/ui/agents/services'><input type=hidden name=csrf value='{csrf}'><input type=hidden name=project value=\"{}\"><button class=secondary>Review Docker services</button></form>",
                        esc(&p.name)
                    );
                }
                details
            } else {
                "<p>Finish active tasks to change settings.</p>".into()
            };
            body += &format!(
                "<details class=card><summary><strong>{}</strong> · {status}<br><span class=muted style='overflow-wrap:anywhere'>{}</span></summary>{details}</details>",
                esc(&p.name),
                esc(&p.path.to_string_lossy())
            );
        }
        state.projects.clone()
    };
    let mut folders = vec![];
    if let Ok(entries) = std::fs::read_dir(s.agents.home.join("projects")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir())
                && path.join(".git").exists()
                && !projects.iter().any(|p| p.enabled && p.path == path)
            {
                folders.push(path);
            }
        }
    }
    folders.sort();
    let mut choices = String::new();
    let mut suggestions = String::new();
    for (i, path) in folders.iter().enumerate() {
        let value = esc(&path.to_string_lossy());
        let name = esc(&project_label(path));
        choices += &format!(
            "<label style='display:flex;align-items:center;gap:.6rem;min-height:44px;overflow-wrap:anywhere'><input type=checkbox name=folder-{i} value=\"{value}\">{name}</label>"
        );
        suggestions += &format!("<option value=\"{value}\"></option>");
    }
    if !folders.is_empty() {
        body+=&format!("<section class=card id=discover><h2>Discover projects</h2><p class=muted>Choose trusted Git folders in <code>~/projects</code>. All three agents will be enabled. New tasks default to Codex in read-only mode.</p>
            <form method=post class=form-stack><input type=hidden name=csrf value=\"{csrf}\">
            <div style='display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr));max-height:44dvh;overflow:auto'>{choices}</div>
            <div class=actions><button name=action value=bulk>Add selected projects</button></div></form></section>");
    }
    let mut blank = Project::new(PathBuf::new());
    blank.name.clear();
    body += &format!(
        "<section class=card><h2>Add project</h2><p class=muted>Choose an existing folder. Git repositories in <code>~/projects</code> appear as suggestions. Add folders outside it directly on the Mac. Only enable projects you trust.</p><datalist id=project-folders>{}</datalist>{}</section></div>",
        suggestions,
        controls(&blank, &csrf, true, &brain)
    );
    render_layout(&s, "Projects", &session, &body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::form;

    #[test]
    fn settings_persist_without_changing_files_or_bypassing_agent_limits() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let path = home.join("projects/example");
        let file = home.join("tenant.json");
        std::fs::create_dir_all(&path).unwrap();
        let agents = Agents {
            home: home.clone(),
            file: Some(file.clone()),
            ..Default::default()
        };
        let mut fields = form(b"action=add&name=Example&path=~/projects/example&provider=claude&claude=on");
        agents.manage(&fields, false).unwrap();
        assert!(agents.manage(&fields, false).is_err());
        let loaded = load(&file, &home, std::iter::empty()).unwrap();
        assert_eq!(loaded[0].default, Provider::Claude);
        assert_eq!(loaded[0].allowed, vec![Provider::Claude]);
        assert_eq!(loaded[0].name, "Example");
        let mut start = form(b"prompt=test&provider=codex");
        start.insert("project".into(), path.display().to_string());
        assert!(agents.launch(&start).is_err());
        start.insert("provider".into(), "claude".into());
        let (chat, _, _) = agents.launch(&start).unwrap();
        fields.insert("action".into(), "remove".into());
        fields.insert("path".into(), path.display().to_string());
        assert!(agents.manage(&fields, false).is_err());
        agents.finish(chat.run, "Completed", None);
        agents.manage(&fields, false).unwrap();
        assert!(path.is_dir());
        assert!(!load(&file, &home, std::iter::once(path.clone())).unwrap()[0].enabled);
        assert!(agents.launch(&start).is_err());
        assert!(directory("~/projects/..", &home, false).is_err());
        assert!(directory("~/projects", &home, false).is_err());
        std::fs::create_dir(home.join("other")).unwrap();
        assert!(directory("~/other", &home, false).is_err());
        assert!(directory("~/other", &home, true).is_ok());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.join("other"), path.join("link")).unwrap();
            assert!(directory("~/projects/example/link", &home, false).is_err());
        }
    }
}

#[cfg(test)]
mod bulk_tests {
    use super::*;
    use crate::ui::form;

    #[test]
    fn validates_whole_selection_before_adding() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let file = home.join("tenant.json");
        let agents = Agents {
            home: home.clone(),
            file: Some(file.clone()),
            ..Default::default()
        };
        let mut f = form(b"action=bulk");
        assert!(agents.manage(&f, false).is_err());
        for n in 0..2 {
            let path = home.join(format!("projects/example {n}"));
            std::fs::create_dir_all(path.join(".git")).unwrap();
            f.insert(format!("folder-{n}"), path.display().to_string());
        }
        f.insert("folder-bad".into(), home.display().to_string());
        assert!(agents.manage(&f, false).is_err());
        assert!(agents.state.lock().unwrap().projects.is_empty());
        assert!(!settings_path(&file).exists());
        f.remove("folder-bad");
        agents.manage(&f, false).unwrap();
        assert_eq!(load(&file, &home, std::iter::empty()).unwrap().len(), 2);
        assert!(agents.manage(&f, false).is_err());
    }
}
