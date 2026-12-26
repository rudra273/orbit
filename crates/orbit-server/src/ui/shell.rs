//! The signed-in shell: navigation, one app bar and the page between them.
//!
//! Five destinations are always in view: a bottom bar on compact windows, a rail on wider ones.
//! The two major tools follow them in the rail, and sit behind **More** in the bottom bar. Pages
//! say which [`Section`] they belong to; nothing is read from titles.

use super::{
    icons, kit,
    page::{Document, Script, brand, esc},
};
use crate::AppState;
use axum::{http::StatusCode, response::Response};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Home,
    Chat,
    Agents,
    Memory,
    Mac,
    Pad,
    Settings,
}

/// The primary destinations, in order: section, address, label, icon.
const DESTINATIONS: [(Section, &str, &str, &str); 5] = [
    (Section::Home, "/ui", "Home", icons::HOME),
    (Section::Agents, "/ui/agents", "Agents", icons::AGENTS),
    (Section::Memory, "/ui/search", "Memory", icons::BRAIN),
    (Section::Chat, "/ui/chat", "Chat", icons::CHAT),
    (Section::Mac, "/ui/mac", "Mac", icons::MAC),
];

const PAD: &str = "/ui/pad";

/// Tools the owner wants in the navigation: address, label, what it does, icon. Anything else
/// belongs in a section's own tabs or in Settings.
pub(super) const TOOLS: [(&str, &str, &str, &str); 2] = [
    (
        PAD,
        "Prompt Pad",
        "Improve prompts, saved prompts and handoffs",
        icons::SPARK,
    ),
    (
        "/ui/live",
        "Orbit Live",
        "See and control your Mac’s screen",
        icons::SCREEN,
    ),
];

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Home => "Orbit",
            Self::Pad => "Prompt Pad",
            Self::Settings => "Settings",
            _ => DESTINATIONS.iter().find(|d| d.0 == self).map_or("Orbit", |d| d.2),
        }
    }
}

/// What the navigation shows about the rest of Orbit.
#[derive(Default)]
struct Badges {
    approvals: usize,
    reviews: i64,
    running: bool,
}

impl Badges {
    async fn load(state: &AppState) -> Self {
        let (running, agents) = state.agents.nav_status();
        Self {
            approvals: agents + state.mac.pending_count(),
            reviews: state.memory.reviews_waiting().await.unwrap_or(0),
            running,
        }
    }

    fn on(&self, section: Section) -> String {
        let count = |n: String, what: &str| {
            format!("<span class=badge-count aria-hidden=true>{n}</span><span class=sr-only>, {n} {what}</span>")
        };
        match section {
            Section::Home if self.approvals > 0 => count(self.approvals.min(99).to_string(), "waiting for approval"),
            Section::Memory if self.reviews > 0 => count(self.reviews.min(99).to_string(), "to review"),
            Section::Agents if self.running => {
                "<span class=badge-dot aria-hidden=true></span><span class=sr-only>, task running</span>".into()
            }
            _ => String::new(),
        }
    }
}

/// A page inside the shell.
pub(super) struct Screen<'a> {
    section: Section,
    title: &'a str,
    status: StatusCode,
    class: &'static str,
    script: Option<Script>,
    back: Option<&'static str>,
    own_bar: bool,
    focused: bool,
}

impl<'a> Screen<'a> {
    pub(super) fn new(section: Section, title: &'a str) -> Self {
        Self {
            section,
            title,
            status: StatusCode::OK,
            class: "",
            script: None,
            back: None,
            own_bar: false,
            focused: false,
        }
    }

    /// A page under Settings, with the way back.
    pub(super) fn setting(title: &'a str) -> Self {
        Self::new(Section::Settings, title).back("/ui/settings")
    }

    pub(super) fn status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// A CSS class for the page's own layout.
    pub(super) fn class(mut self, class: &'static str) -> Self {
        self.class = class;
        self
    }

    pub(super) fn script(mut self, script: Script) -> Self {
        self.script = Some(script);
        self
    }

    /// Shows a back arrow to the page above this one.
    pub(super) fn back(mut self, href: &'static str) -> Self {
        self.back = Some(href);
        self
    }

    /// The page draws its own app bar.
    pub(super) fn own_bar(mut self) -> Self {
        self.own_bar = true;
        self
    }

    /// Hides the bottom bar on compact windows, where the page needs the room.
    pub(super) fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub(super) async fn render(self, state: &AppState, body: &str) -> Response {
        let badges = Badges::load(state).await;
        let class = [self.class, if self.focused { "is-focused" } else { "" }]
            .into_iter()
            .filter(|c| !c.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let bar = if self.own_bar { String::new() } else { self.app_bar() };
        Document::new(self.status, &format!("{} · Orbit", self.title))
            .class(&class)
            .script(self.script)
            .render(&format!(
                "<a class=skip-link href=\"#main\">Skip to content</a>\
                 <div class=shell>{}\
                 <div class=workspace>{bar}<main class=content id=main tabindex=-1>{body}</main></div></div>{}",
                navigation(self.section, &badges),
                more()
            ))
    }

    fn app_bar(&self) -> String {
        let lead = match self.back {
            Some(href) => icon_link(href, icons::BACK, "Back"),
            None => format!(
                "<span class=\"brand-mark app-bar-mark\" aria-hidden=true>{}</span>",
                icons::BRAND_SVG
            ),
        };
        // The rail carries the logo and name, so there Home is just Home.
        let title = match self.section {
            Section::Home => "<span class=phone-only>Orbit</span><span class=rail-only>Home</span>",
            section => section.label(),
        };
        let search = if self.section == Section::Memory {
            String::new()
        } else {
            icon_link("/ui/search", icons::SEARCH, "Search memory")
        };
        let settings = if self.section == Section::Settings {
            String::new()
        } else {
            icon_link("/ui/settings", icons::SETTINGS, "Settings")
        };
        format!("<header class=app-bar>{lead}<span class=app-bar-title>{title}</span>{search}{settings}</header>")
    }
}

pub(super) fn icon_link(href: &str, icon: &str, label: &str) -> String {
    format!(
        "<a class=icon-btn href=\"{}\" aria-label=\"{}\">{icon}</a>",
        esc(href),
        esc(label)
    )
}

fn navigation(current: Section, badges: &Badges) -> String {
    let links: String = DESTINATIONS
        .iter()
        .map(|(section, href, label, icon)| {
            format!(
                "<a class=nav-item href=\"{href}\"{}><span class=nav-icon>{icon}{}</span><span class=nav-label>{label}</span></a>",
                if *section == current { " aria-current=page" } else { "" },
                badges.on(*section),
            )
        })
        .collect();
    let tools: String = TOOLS
        .iter()
        .map(|(href, label, _, icon)| {
            // Orbit Live fills the window, without this navigation.
            let current = if current == Section::Pad && *href == PAD { " aria-current=page" } else { "" };
            format!("<a class=nav-item href=\"{href}\"{current}><span class=nav-icon>{icon}</span><span class=nav-label>{label}</span></a>")
        })
        .collect();
    format!(
        "<nav class=nav aria-label=Main>{}{links}\
         <button type=button class=\"nav-item nav-more\" popovertarget=more{}><span class=nav-icon>{}</span><span class=nav-label>More</span></button>\
         <div class=nav-tools>{tools}</div></nav>",
        brand(),
        // Phones find Prompt Pad behind this button.
        if current == Section::Pad {
            " aria-current=true"
        } else {
            ""
        },
        icons::APPS
    )
}

/// The tools, for the bottom bar, which has no room for them.
fn more() -> String {
    let rows: String = TOOLS
        .iter()
        .map(|(href, title, support, icon)| {
            kit::Row {
                icon,
                title,
                support,
                trailing: "",
                opens: kit::Opens::Page(href),
            }
            .html()
        })
        .collect();
    kit::sheet("more", "More", &kit::list(&rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_marks_one_destination_and_counts_what_waits() {
        let badges = Badges {
            approvals: 2,
            reviews: 120,
            running: true,
        };
        let nav = navigation(Section::Memory, &badges);
        assert_eq!(nav.matches("class=nav-item").count(), DESTINATIONS.len() + TOOLS.len());
        let more = more();
        for (href, ..) in TOOLS {
            let link = format!("href=\"{href}\"");
            assert!(nav.contains(&link) && more.contains(&link), "{href}");
        }
        assert_eq!(nav.matches("aria-current=page").count(), 1);
        assert!(nav.contains("href=\"/ui/search\" aria-current=page"));
        let pad = navigation(Section::Pad, &badges);
        assert_eq!(pad.matches("aria-current=page").count(), 1);
        assert!(pad.contains("href=\"/ui/pad\" aria-current=page"));
        assert!(nav.contains("2 waiting for approval") && nav.contains("99 to review") && nav.contains("task running"));
        assert_eq!(
            navigation(Section::Settings, &Badges::default())
                .matches("aria-current")
                .count(),
            0
        );
    }
}
