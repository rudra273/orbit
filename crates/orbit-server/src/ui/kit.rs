//! Material components as typed Rust, so pages compose them instead of writing class names.
//! Arguments documented as text are escaped here; arguments documented as HTML are not.

use super::{icons, page::esc};

/// One line in a list: an icon, a title, supporting text and what it opens.
pub(super) struct Row<'a> {
    /// Icon HTML.
    pub icon: &'a str,
    pub title: &'a str,
    pub support: &'a str,
    /// HTML at the end of the row.
    pub trailing: &'a str,
    pub opens: Opens<'a>,
}

pub(super) enum Opens<'a> {
    Page(&'a str),
    /// The id of a [`sheet`] on the same page.
    Sheet(&'a str),
}

impl Row<'_> {
    pub(super) fn html(&self) -> String {
        self.beside("")
    }

    /// The row with a control next to it. `control` is HTML.
    pub(super) fn beside(&self, control: &str) -> String {
        let support = if self.support.is_empty() {
            String::new()
        } else {
            format!("<span class=row-support>{}</span>", esc(self.support))
        };
        let inner = format!(
            "<span class=row-icon>{}</span><span class=row-text><span class=row-title>{}</span>{support}</span>{}",
            self.icon,
            esc(self.title),
            self.trailing,
        );
        match self.opens {
            Opens::Page(href) => format!("<li><a class=row href=\"{}\">{inner}</a>{control}</li>", esc(href)),
            Opens::Sheet(id) => {
                format!(
                    "<li><button type=button class=row popovertarget=\"{}\">{inner}</button>{control}</li>",
                    esc(id)
                )
            }
        }
    }
}

/// Groups rows. `rows` is HTML from [`Row::html`].
pub(super) fn list(rows: &str) -> String {
    format!("<ul class=list>{rows}</ul>")
}

/// A titled block. `action` and `body` are HTML.
pub(super) fn section(title: &str, action: &str, body: &str) -> String {
    format!(
        "<section class=block><div class=block-head><h2>{}</h2>{action}</div>{body}</section>",
        esc(title)
    )
}

/// A sheet that rises from the bottom. It takes focus, so a screen reader reads its title.
/// Tapping outside closes it and does nothing else.
/// `body` is HTML.
pub(super) fn sheet(id: &str, title: &str, body: &str) -> String {
    let id = esc(id);
    format!(
        "<div id=\"{id}\" popover autofocus tabindex=-1 class=sheet role=dialog aria-labelledby=\"{id}-title\"><div class=sheet-panel>\
         <div class=sheet-head><h2 id=\"{id}-title\">{}</h2>\
         <button type=button class=icon-btn popovertarget=\"{id}\" popovertargetaction=hide aria-label=Close>{}</button></div>\
         {body}</div></div>",
        esc(title),
        icons::CLOSE,
    )
}
