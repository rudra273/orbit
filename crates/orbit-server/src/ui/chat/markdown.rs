//! One renderer for previews and history. Never load model-provided images or execute HTML.
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};

pub(super) fn render(text: &str) -> String {
    let mut out = String::new();
    let events =
        Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).filter_map(|event| match event {
            Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => None,
            Event::Start(Tag::Link { dest_url, .. }) => {
                let url = reqwest::Url::parse(&dest_url)
                    .ok()
                    .filter(|u| matches!(u.scheme(), "https" | "http"));
                Some(Event::Html(match url {
                    Some(url) => format!(
                        "<a target=\"_blank\" rel=\"noopener noreferrer\" href=\"{}\">",
                        super::esc(url.as_str())
                    )
                    .into(),
                    None => "<a>".into(),
                }))
            }
            Event::End(TagEnd::Link) => Some(Event::Html("</a>".into())),
            event => Some(event),
        });
    html::push_html(&mut out, events);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readable_but_inert() {
        let html = render(
            "## Result\n\n**bold** and `inline`\n\n- one\n- two\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```rust\nif x < 1 {}\n```\n\n<script>alert(1)</script>\n\n![alt](https://bad.invalid) [unsafe](javascript:bad) [good](https://example.org)",
        );
        for expected in [
            "<h2>",
            "<strong>",
            "<li>",
            "<table>",
            "<pre><code",
            "&lt;script&gt;",
            "https://example.org",
        ] {
            assert!(html.contains(expected), "{html}");
        }
        for bad in ["<script", "<img", "javascript:", "bad.invalid"] {
            assert!(!html.contains(bad));
        }
    }
}
