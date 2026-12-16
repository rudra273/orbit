//! Reusable HTML components shared across all Orbit UI screens.

use super::page::esc;
use orbit_memory::BeliefItem;

/// Renders semantic epistemic tags for a belief.
pub fn belief_tags(b: &BeliefItem) -> String {
    let basis_cls = match b.basis.as_str() {
        "stated" => "tag b-stated",
        "observed" => "tag b-observed",
        "reported" => "tag b-reported",
        "inferred" => "tag b-inferred",
        _ => "tag",
    };
    let standing_cls = match b.standing.as_str() {
        "confirmed" => "tag s-confirmed",
        "disputed" => "tag s-disputed",
        _ => "tag",
    };
    let mut out = format!(
        "<span class=\"{basis_cls}\"><span class=tag-dot aria-hidden=true></span>{}</span>\
         <span class=\"{standing_cls}\">{}</span>",
        esc(&b.basis),
        esc(&b.standing),
    );
    if b.lifecycle != "current" {
        out.push_str(&format!("<span class=tag>{}</span>", esc(&b.lifecycle)));
    }
    if !b.servable() {
        out.push_str("<span class=\"tag warn\">needs your confirmation</span>");
    }
    out
}

/// Renders a responsive list of beliefs (replaces cramped HTML tables on mobile).
pub fn belief_list(items: &[BeliefItem], empty_message: &str) -> String {
    if items.is_empty() {
        return format!("<p class=empty>{}</p>", esc(empty_message));
    }
    let rows: String = items
        .iter()
        .map(|b| {
            let scope: String = b
                .scope
                .iter()
                .map(|(k, v)| format!("<span class=tag>{}: {}</span>", esc(k), esc(v)))
                .collect();
            format!(
                "<li class=belief-row>\
                 <a class=belief-link href=\"/ui/belief/{id}\">{text}</a>\
                 <div class=belief-meta>{tags}{scope}<span class=belief-date>{from}</span></div>\
                 </li>",
                id = esc(&b.id),
                text = esc(&b.text),
                tags = belief_tags(b),
                from = b.valid_from.date_naive(),
            )
        })
        .collect();
    format!("<ul class=belief-list>{rows}</ul>")
}

/// Sub-navigation strip for the System section (`Clients`, `Security`, `Embeddings`, `Backups`).
pub fn system_subnav(active: &str) -> String {
    let items = [
        ("clients", "/ui/clients", "Clients"),
        ("security", "/ui/settings/security", "Security"),
        ("embeddings", "/ui/settings/embeddings", "Embeddings"),
        ("backups", "/ui/backups", "Backups"),
    ];
    let links: String = items
        .into_iter()
        .map(|(key, href, label)| {
            format!(
                "<a href=\"{href}\"{}>{label}</a>",
                if key == active { " aria-current=page" } else { "" }
            )
        })
        .collect();
    format!("<nav class=subnav aria-label=\"System sections\">{links}</nav>")
}

/// Sub-navigation strip for the Memory section (`Brain`, `Review`, `Search`).
pub fn memory_subnav(active: &str, review_count: i64) -> String {
    let badge = if review_count > 0 {
        format!(" <span class=subnav-count>{review_count}</span>")
    } else {
        String::new()
    };
    let items = [
        ("brain", "/ui/brain", "Brain".to_string()),
        ("review", "/ui/review", format!("Review{badge}")),
        ("search", "/ui/search", "Search".to_string()),
    ];
    let links: String = items
        .into_iter()
        .map(|(key, href, label)| {
            format!(
                "<a href=\"{href}\"{}>{label}</a>",
                if key == active { " aria-current=page" } else { "" }
            )
        })
        .collect();
    format!("<nav class=subnav aria-label=\"Memory sections\">{links}</nav>")
}
