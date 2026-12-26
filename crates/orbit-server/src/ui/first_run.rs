//! The first steps of a new Orbit: a checklist on Home, and the guide that sets up a phone.
//!
//! What is done is read from Orbit itself. Only the owner's choice to skip a step is saved, in a
//! small file beside the other choices for this Mac.

use super::{
    kit::{self, Opens, Row},
    shell::{Screen, Section},
    *,
};
use std::{
    collections::BTreeSet,
    path::{Path as FilePath, PathBuf},
    sync::Mutex,
};

pub(super) const PHONE: &str = "/ui/settings/phone";

/// A step a new owner takes after signing in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    App,
    Folders,
    Phone,
}

impl Step {
    const ALL: [Self; 3] = [Self::App, Self::Folders, Self::Phone];

    fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Folders => "folders",
            Self::Phone => "phone",
        }
    }

    /// Icon, title, why it helps, and where it is done.
    fn about(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::App => (
                icons::CLIENTS,
                "Connect an AI app",
                "Claude, Codex and others then share this memory",
                "/ui/clients",
            ),
            Self::Folders => (
                icons::FOLDER,
                "Choose agent folders",
                "Pick the projects agents may work in",
                "/ui/settings/projects",
            ),
            Self::Phone => (
                icons::PHONE,
                "Set up your phone",
                "Answer agents and ask your memory from anywhere",
                PHONE,
            ),
        }
    }
}

/// Steps that no longer need the owner's attention.
#[derive(Default)]
pub struct Settled {
    file: Mutex<Option<PathBuf>>,
    steps: Mutex<BTreeSet<Step>>,
}

impl Settled {
    /// Load earlier choices. A missing or damaged file only means the checklist shows again.
    pub fn configure(&self, file: PathBuf) {
        *self.steps.lock().unwrap() = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        *self.file.lock().unwrap() = Some(file);
    }

    fn has(&self, step: Step) -> bool {
        self.steps.lock().unwrap().contains(&step)
    }

    fn add(&self, new: &[Step]) -> std::io::Result<()> {
        let mut steps = self.steps.lock().unwrap();
        let mut next = steps.clone();
        next.extend(new);
        if next == *steps {
            return Ok(());
        }
        if let Some(file) = &*self.file.lock().unwrap() {
            let dir = file.parent().unwrap_or(FilePath::new("."));
            std::fs::create_dir_all(dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut temp, &next)?;
            temp.persist(file)?;
        }
        *steps = next;
        Ok(())
    }
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/home/skip", post(skip))
        .route(PHONE, get(phone))
}

/// Whether a step is done. `None` when it could not be read.
async fn done(state: &AppState, step: Step) -> Option<bool> {
    match step {
        Step::App => settings::connected_apps(state).await.map(|n| n > 0),
        Step::Folders => Some(state.agents.folder_count() > 0),
        Step::Phone => state.ui.has_phone().await.ok(),
    }
}

/// The checklist. Nothing once every step is done or skipped, and it stays gone from then on.
pub(super) async fn checklist(state: &AppState, csrf: &str) -> String {
    if Step::ALL.iter().all(|s| state.settled.has(*s)) {
        return String::new();
    }
    let mut finished = vec![];
    let mut open = vec![];
    let mut unread = false;
    for step in Step::ALL {
        match done(state, step).await {
            Some(true) => finished.push(step),
            Some(false) if !state.settled.has(step) => open.push(step),
            Some(false) => {}
            // No reason to nag now, and none to stop asking for good.
            None => unread = true,
        }
    }
    if open.is_empty() && unread {
        return String::new();
    }
    if open.is_empty() {
        if let Err(error) = state.settled.add(&Step::ALL) {
            tracing::warn!(%error, "could not save that setup is finished");
        }
        return String::new();
    }
    draw(&finished, &open, csrf)
}

fn draw(finished: &[Step], open: &[Step], csrf: &str) -> String {
    let ticks: String = std::iter::once("Sign in")
        .chain(finished.iter().map(|s| s.about().1))
        .map(|title| {
            format!(
                "<li class=step-done>{}<span>{title}</span><span class=sr-only>, done</span></li>",
                icons::CHECK
            )
        })
        .collect();
    let rows: String = open
        .iter()
        .map(|step| {
            let (icon, title, support, href) = step.about();
            let skip = format!(
                "<form method=post action=\"/ui/home/skip\"><input type=hidden name=csrf value=\"{}\">\
                 <button class=btn-ghost name=step value={} aria-label=\"Skip: {title}\">Skip</button></form>",
                esc(csrf),
                step.name(),
            );
            Row {
                icon,
                title,
                support,
                trailing: "",
                opens: Opens::Page(href),
            }
            .beside(&skip)
        })
        .collect();
    // Before anything is connected this is the owner's first look at Orbit.
    let (title, intro) = if finished.is_empty() && open.len() == Step::ALL.len() {
        (
            "Welcome to Orbit",
            "<p class=block-note>One private memory for all your AI apps. Three steps get you going, and you can skip any of them.</p>",
        )
    } else {
        ("Finish setting up", "")
    };
    kit::section(
        title,
        &format!(
            "<span class=block-note>{} of {} done</span>",
            finished.len() + 1,
            finished.len() + 1 + open.len()
        ),
        &(intro.to_string() + &kit::list(&(rows + &ticks))),
    )
}

async fn skip(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&state, &headers, &body).await {
        Ok(ok) => ok,
        Err(page) => return *page,
    };
    let Some(step) = Step::ALL
        .into_iter()
        .find(|s| fields.get("step").is_some_and(|v| v == s.name()))
    else {
        return failure(StatusCode::BAD_REQUEST, "Choose a step to skip.");
    };
    match state.settled.add(&[step]) {
        Ok(()) => Redirect::to("/ui?done=skipped").into_response(),
        Err(e) => internal(e),
    }
}

/// Everything a phone needs, in order. The first two steps happen on the Mac.
async fn phone(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let on = state.has_https();
    let paired = match state.ui.has_phone().await {
        Ok(paired) => paired,
        Err(e) => return internal(e),
    };
    let step = |n: usize, title: &str, done: bool, body: &str| {
        let mark = if done {
            format!("{}<span class=sr-only>Done</span>", icons::CHECK)
        } else {
            n.to_string()
        };
        format!(
            "<li class=\"guide-step{}\"><span class=guide-mark>{mark}</span><div><h2>{title}</h2>{body}</div></li>",
            if done { " is-done" } else { "" }
        )
    };
    let pair = if paired {
        "<p>A phone is signed in. To add another, choose <b>Pair device</b> on the Mac.</p>"
    } else if on {
        "<p>On the Mac, choose <b>Pair device</b> above. Scan the code with your phone’s camera, check that both screens show the same letters and numbers, then approve on the Mac.</p>"
    } else {
        "<p>Turn on phone access first. A <b>Pair device</b> button then appears above.</p>"
    };
    let steps = [
        step(
            1,
            "Turn on phone access",
            on,
            &format!(
                "<p>Install <a href=\"https://tailscale.com/download\" rel=noreferrer>Tailscale</a> on the Mac and the phone and sign in to the same account on both. It makes a private connection, so Orbit is never open to the internet.</p>{}",
                mac::mobile_panel(&state, &headers, &session, "phone")
            ),
        ),
        step(2, "Connect your phone", paired, pair),
        step(
            3,
            "Add Orbit to your Home Screen",
            false,
            "<p>Open Orbit on the phone, then:</p><ul class=plain>\
             <li><b>iPhone, in Safari:</b> Share → Add to Home Screen. You may need to sign in once more from the new icon.</li>\
             <li><b>Android, in Chrome:</b> ⋮ → Add to Home screen → Install.</li></ul>",
        ),
        step(
            4,
            "Make signing in quick",
            false,
            "<p>On the phone, <a href=\"/ui/settings/security\">add a passkey</a>. Next time, Face ID or your fingerprint is enough.</p>",
        ),
        step(
            5,
            "Get alerts",
            false,
            "<p>On the phone, <a href=\"/ui/settings/notifications\">turn on notifications</a> to hear when an agent needs you.</p>",
        ),
    ]
    .concat();
    Screen::new(Section::Settings, "Set up your phone")
        .back("/ui/settings")
        .script(page::Script::Phone)
        .render(
            &state,
            &format!(
                "<header class=page-head><div><h1>Set up your phone</h1>\
                 <p class=block-note>Start on the Mac, finish on the phone.</p></div></header>\
                 <ol class=\"guide narrow\">{steps}</ol>"
            ),
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_owner_is_welcomed_and_later_sees_only_what_is_left() {
        let first = draw(&[], &Step::ALL, "t");
        assert!(first.contains("Welcome to Orbit") && first.contains("1 of 4 done"));
        assert_eq!(first.matches("value=phone").count(), 1);
        let later = draw(&[Step::App], &[Step::Phone], "t");
        assert!(later.contains("Finish setting up") && later.contains("2 of 3 done"));
        assert!(later.contains("Connect an AI app") && !later.contains("Choose agent folders"));
    }

    #[test]
    fn skipped_steps_survive_a_restart_and_a_damaged_file_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("orbit/setup.json");
        let settled = Settled::default();
        settled.configure(file.clone());
        settled.add(&[Step::Phone]).unwrap();
        let again = Settled::default();
        again.configure(file.clone());
        assert!(again.has(Step::Phone) && !again.has(Step::App));
        std::fs::write(&file, "?").unwrap();
        again.configure(file);
        assert!(!again.has(Step::Phone));
    }
}
