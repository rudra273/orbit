//! Reusable HTML components shared across all Orbit UI screens.

use super::page::esc;
use orbit_memory::BeliefItem;

/// Where a belief comes from, in the owner's words. The technical name stays in the detail view.
pub fn basis_word(basis: &str) -> &'static str {
    match basis {
        "stated" => "You said this",
        "observed" => "Seen in your files",
        "reported" => "An AI reported this",
        "inferred" => "Orbit's guess",
        _ => "Not certain",
    }
}

/// Anything about a belief beyond its source that the owner should notice.
fn standing_words(b: &BeliefItem) -> Vec<&'static str> {
    let mut out = Vec::new();
    match b.standing.as_str() {
        "confirmed" => out.push("confirmed by you"),
        "disputed" => out.push("sources disagree"),
        _ => {}
    }
    if b.lifecycle != "current" {
        out.push("no longer current");
    }
    out
}

/// A belief's source and state as labels, for the page about it.
pub fn belief_tags(b: &BeliefItem) -> String {
    let mut out = format!(
        "<span class=\"tag b-{}\"><span class=tag-dot aria-hidden=true></span>{}</span>",
        esc(&b.basis),
        basis_word(&b.basis),
    );
    for word in standing_words(b) {
        let class = match word {
            "confirmed by you" => "tag ok",
            "sources disagree" => "tag danger",
            _ => "tag",
        };
        out.push_str(&format!("<span class=\"{class}\">{word}</span>"));
    }
    if !b.servable() {
        out.push_str("<span class=\"tag warn\">needs your confirmation</span>");
    }
    out
}

/// One belief as a list row that opens it.
pub fn belief_row(b: &BeliefItem) -> String {
    let mut about: Vec<String> = vec![basis_word(&b.basis).into()];
    about.extend(standing_words(b).into_iter().map(String::from));
    about.extend(b.scope.iter().map(|(k, v)| format!("{k}: {v}")));
    about.push(b.valid_from.format("%-d %b %Y").to_string());
    format!(
        "<li><a class=row href=\"/ui/belief/{}\"><span class=\"basis-dot b-{}\" aria-hidden=true></span>\
         <span class=row-text><span class=row-title>{}</span><span class=row-support>{}</span></span></a></li>",
        esc(&b.id),
        esc(if b.standing == "disputed" { "disputed" } else { &b.basis }),
        esc(&b.text),
        esc(&about.join(" · ")),
    )
}

/// How many rows a list shows before the rest fold away.
const SHOWN: usize = 8;

/// Rows with everything after the first few behind a disclosure. Each row is HTML.
pub fn folded(rows: &[String], what: &str) -> String {
    if rows.len() <= SHOWN + 2 {
        return format!("<ul class=list>{}</ul>", rows.concat());
    }
    format!(
        "<ul class=list>{}</ul><details class=more><summary>Show {} more {}</summary><ul class=list>{}</ul></details>",
        rows[..SHOWN].concat(),
        rows.len() - SHOWN,
        esc(what),
        rows[SHOWN..].concat(),
    )
}

pub fn belief_list(items: &[BeliefItem], empty_message: &str) -> String {
    if items.is_empty() {
        return format!("<p class=empty>{}</p>", esc(empty_message));
    }
    folded(&items.iter().map(belief_row).collect::<Vec<_>>(), "memories")
}

/// The result of an action, shown at the top of the page it returns to. `text` is escaped here.
pub fn done(text: Option<&str>) -> String {
    text.map_or(String::new(), |text| {
        format!(
            "<div class=\"callout ok\" role=status>{}<span>{}</span></div>",
            super::icons::CHECK,
            esc(text)
        )
    })
}

fn subnav(label: &str, items: &[(&str, &str, String)], active: &str) -> String {
    let links: String = items
        .iter()
        .map(|(key, href, text)| {
            format!(
                "<a href=\"{href}\"{}>{text}</a>",
                if *key == active { " aria-current=page" } else { "" }
            )
        })
        .collect();
    format!("<nav class=subnav aria-label=\"{label}\">{links}</nav>")
}

/// Sections of Memory. Each opens its own page.
pub fn memory_subnav(active: &str, review_count: i64) -> String {
    let review = if review_count > 0 {
        format!("Review <span class=subnav-count>{review_count}</span>")
    } else {
        "Review".into()
    };
    subnav(
        "Memory sections",
        &[
            ("search", "/ui/search", "Search".into()),
            ("review", "/ui/review", review),
            ("brain", "/ui/brain", "Map".into()),
        ],
        active,
    )
}

/// Sections of Mac. Screen opens full-window.
pub fn mac_subnav(active: &str) -> String {
    subnav(
        "Mac sections",
        &[
            ("status", "/ui/mac", "Status".into()),
            ("screen", "/ui/live", "Orbit Live".into()),
            ("activity", "/ui/activity", "Activity".into()),
        ],
        active,
    )
}
