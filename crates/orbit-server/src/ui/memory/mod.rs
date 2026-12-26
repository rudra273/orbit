//! Memory: search, review, the map, and the pages behind each belief.

mod about;
mod belief;
mod map;
mod review;
mod search;

use super::{
    components::{belief_list, belief_tags, done, folded, memory_subnav},
    kit::{self, Opens, Row},
    shell::{Screen, Section},
    *,
};
use orbit_memory::{BeliefItem, CorrectAction, CorrectRequest, When};
use orbit_recall::{ExactRequest, SearchRequest};

pub(super) use review::{answerable, explain};

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/brain", get(map::brain_page))
        .route("/ui/search", get(search::search))
        .route("/ui/about/{id}", get(about::about))
        .route("/ui/belief/{id}", get(belief::belief).post(belief::act))
        .route("/ui/review", get(review::review))
        .route("/ui/review/{id}", post(review::dismiss))
}

fn screen(title: &str) -> Screen<'_> {
    Screen::new(Section::Memory, title)
}

#[derive(serde::Deserialize, Default)]
struct Notice {
    #[serde(default)]
    done: Option<String>,
}
