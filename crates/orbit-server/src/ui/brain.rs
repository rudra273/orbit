//! The brain page: every current belief drawn as a graph, and what the memory holds in numbers.
//!
//! The layout is computed here, on the server, with a force-directed pass
//! (Fruchterman–Reingold: linked things pull together, everything pushes apart, a gentle pull
//! keeps it centred) and drawn as inline SVG. No script runs: hovering a link or a node shows
//! what it says through SVG titles and CSS, clicking a node refocuses the graph on it, and
//! clicking a link opens the belief.

use super::page::{esc, query};
use orbit_memory::{BrainGraph, GraphEdge, Overview};
use std::collections::HashMap;
use std::fmt::Write;

const W: f64 = 1200.0;
const H: f64 = 760.0;

/// The graph's colour for each kind of thing.
fn node_colour(kind: &str) -> &'static str {
    match kind {
        "self" => "#ffd166",
        "project" => "#7c9cff",
        "person" => "#ff7eb6",
        "technology" => "#4fd1c5",
        "service" => "#b794f6",
        "value" => "#8b93a7",
        _ => "#9ae6b4",
    }
}

/// The colour for each basis; a disputed belief is drawn red whatever its basis.
pub fn basis_colour(basis: &str) -> &'static str {
    match basis {
        "stated" => "#6ee7b7",
        "observed" => "#60a5fa",
        "reported" => "#c4b5fd",
        "inferred" => "#fbbf24",
        _ => "#94a3b8",
    }
}

/// What each basis means, in a few words.
pub fn basis_meaning(basis: &str) -> &'static str {
    match basis {
        "stated" => "in your own words",
        "observed" => "seen in your files",
        "reported" => "relayed by an AI",
        "inferred" => "Orbit's guess from your choices",
        _ => "assumed, never said",
    }
}

/// A kind of memory, as a person would name it.
pub fn kind_name(kind: &str) -> String {
    match kind {
        "identity.tendency" => "Your tendencies".into(),
        "preference" => "Preferences".into(),
        "project.stack" => "Tech stacks".into(),
        "project.config" => "Project settings".into(),
        "project.decision" => "Decisions".into(),
        "project.people" => "People".into(),
        "project.procedure" => "How-tos".into(),
        "project.rationale" => "Reasons behind choices".into(),
        "project.architecture" => "Architecture".into(),
        "service.config" => "Service settings".into(),
        "prospective.intention" => "Plans".into(),
        other => {
            let mut s = other.replace(['.', '_'], " ");
            if let Some(c) = s.get(..1) {
                s.replace_range(..1, &c.to_uppercase());
            }
            s
        }
    }
}

fn hash(s: &str) -> u64 {
    // FNV-1a: a fixed starting layout, so the same brain draws the same way every time.
    s.bytes()
        .fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Positions for every node, fitted to the canvas.
fn layout(graph: &BrainGraph) -> Vec<(f64, f64)> {
    let n = graph.nodes.len();
    let index: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.as_str(), i))
        .collect();
    let edges: Vec<(usize, usize)> = graph
        .edges
        .iter()
        .filter_map(|e| Some((*index.get(e.from.as_str())?, *index.get(e.to.as_str())?)))
        .collect();
    let centre = graph.nodes.iter().position(|v| v.kind == "self");
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for &(a, b) in &edges {
        if graph.nodes[b].kind == "value" {
            parent[b] = Some(a);
        }
    }

    // Start: the user at the centre, projects on a ring, other things farther out, and each value
    // beside the thing it belongs to.
    let mut pos: Vec<(f64, f64)> = graph
        .nodes
        .iter()
        .map(|v| {
            let h = hash(&v.id);
            let angle = (h % 3600) as f64 / 3600.0 * std::f64::consts::TAU;
            let r = match v.kind.as_str() {
                "self" => 0.0,
                "project" => 220.0,
                _ => 330.0 + (h >> 20 & 63) as f64,
            };
            (r * angle.cos(), r * angle.sin())
        })
        .collect();
    for i in 0..n {
        if let Some(p) = parent[i] {
            let a = (hash(&graph.nodes[i].id) % 360) as f64 / 360.0 * std::f64::consts::TAU;
            pos[i] = (pos[p].0 + 40.0 * a.cos(), pos[p].1 + 40.0 * a.sin());
        }
    }

    let k = ((W * H) / n.max(1) as f64).sqrt() * 0.55;
    let iterations = (40_000_000 / (n * n).max(1)).clamp(60, 320);
    let mut temperature = W / 8.0;
    let cooling = temperature / iterations as f64;
    let mut shift = vec![(0.0f64, 0.0f64); n];
    for _ in 0..iterations {
        shift.iter_mut().for_each(|d| *d = (0.0, 0.0));
        for i in 0..n {
            for j in (i + 1)..n {
                let (dx, dy) = (pos[i].0 - pos[j].0, pos[i].1 - pos[j].1);
                let d2 = (dx * dx + dy * dy).max(0.01);
                let f = k * k / d2;
                shift[i].0 += dx * f;
                shift[i].1 += dy * f;
                shift[j].0 -= dx * f;
                shift[j].1 -= dy * f;
            }
        }
        for &(a, b) in &edges {
            let (dx, dy) = (pos[a].0 - pos[b].0, pos[a].1 - pos[b].1);
            let d = (dx * dx + dy * dy).sqrt().max(0.1);
            // Values sit close to their owner; links between things are given more room.
            let pull = if graph.nodes[b].kind == "value" { 2.2 } else { 1.0 };
            let f = d * pull / k;
            shift[a].0 -= dx * f;
            shift[a].1 -= dy * f;
            shift[b].0 += dx * f;
            shift[b].1 += dy * f;
        }
        for i in 0..n {
            if Some(i) == centre {
                continue;
            }
            // Gravity, so separate islands of memory stay on the canvas.
            shift[i].0 -= pos[i].0 * 0.04;
            shift[i].1 -= pos[i].1 * 0.06;
            let (dx, dy) = shift[i];
            let d = (dx * dx + dy * dy).sqrt().max(0.01);
            let step = d.min(temperature);
            pos[i].0 += dx / d * step;
            pos[i].1 += dy / d * step;
        }
        temperature = (temperature - cooling).max(1.0);
    }

    // Fit to the canvas, keeping the aspect ratio.
    let margin = 70.0;
    let (min_x, max_x) = pos
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (min_y, max_y) = pos
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
    let scale = ((W - 2.0 * margin) / (max_x - min_x).max(1.0)).min((H - 2.0 * margin) / (max_y - min_y).max(1.0));
    let (cx, cy) = ((min_x + max_x) / 2.0, (min_y + max_y) / 2.0);
    pos.iter()
        .map(|p| (W / 2.0 + (p.0 - cx) * scale, H / 2.0 + (p.1 - cy) * scale))
        .collect()
}

fn label_of(v: &orbit_memory::GraphNode) -> String {
    if v.kind == "self" {
        "You".to_string()
    } else {
        short(&v.label, if v.kind == "value" { 26 } else { 30 })
    }
}

/// Which nodes keep their label on: the most connected first, each only where it overlaps no
/// label already placed. The rest show theirs on hover.
fn placed_labels(graph: &BrainGraph, pos: &[(f64, f64)], degree: &[usize]) -> Vec<bool> {
    // A small graph, such as one focused on a single thing, labels everything that fits.
    let small = graph.nodes.len() <= 40;
    let mut order: Vec<usize> = (0..graph.nodes.len())
        .filter(|&i| {
            let v = &graph.nodes[i];
            small || (v.kind != "value" && (degree[i] >= 2 || v.kind == "self"))
        })
        .collect();
    order.sort_by_key(|&i| {
        (
            graph.nodes[i].kind != "self",
            graph.nodes[i].kind == "value",
            std::cmp::Reverse(degree[i]),
        )
    });
    let mut boxes: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut shown = vec![false; graph.nodes.len()];
    for i in order {
        let (x, y) = pos[i];
        let half = label_of(&graph.nodes[i]).chars().count() as f64 * 3.4 + 3.0;
        let r = 4.5 + 1.8 * (degree[i] as f64).sqrt();
        let b = (x - half, y + r + 2.0, x + half, y + r + 17.0);
        if boxes.iter().all(|o| b.2 < o.0 || b.0 > o.2 || b.3 < o.1 || b.1 > o.3) {
            boxes.push(b);
            shown[i] = true;
        }
    }
    shown
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max - 1).collect::<String>())
    }
}

fn edge_style(e: &GraphEdge) -> (&'static str, &'static str) {
    let colour = if e.standing == "disputed" {
        "#f87171"
    } else {
        basis_colour(&e.basis)
    };
    let class = match (e.basis.as_str(), e.standing.as_str()) {
        (_, "disputed") => "e disputed",
        ("inferred", _) => "e inferred",
        ("assumed", _) => "e assumed",
        _ => "e",
    };
    (colour, class)
}

/// The graph as inline SVG.
pub fn svg(graph: &BrainGraph, focus: Option<&str>) -> String {
    if graph.nodes.is_empty() {
        return "<div class=brain-empty>Nothing in memory yet. Connect an AI and talk to it; what you tell it \
                lands here.</div>"
            .into();
    }
    let pos = layout(graph);
    let index: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.as_str(), i))
        .collect();
    let mut degree = vec![0usize; graph.nodes.len()];
    for e in &graph.edges {
        if let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str())) {
            degree[a] += 1;
            degree[b] += 1;
        }
    }

    let mut out = String::new();
    let _ = write!(
        out,
        "<svg class=brain viewBox=\"0 0 {W} {H}\" role=img aria-label=\"Your memory as a graph: {} things, {} beliefs\">\
         <defs><radialGradient id=space cx=50% cy=50% r=70%><stop offset=0% stop-color=#1b2140 />\
         <stop offset=60% stop-color=#0d1024 /><stop offset=100% stop-color=#05060f /></radialGradient>\
         <radialGradient id=core><stop offset=0% stop-color=#fff7d6 /><stop offset=45% stop-color=#ffd166 />\
         <stop offset=100% stop-color=#ffd166 stop-opacity=0 /></radialGradient>\
         <filter id=glow x=-50% y=-50% width=200% height=200%><feGaussianBlur stdDeviation=3.2 result=b />\
         <feMerge><feMergeNode in=b /><feMergeNode in=SourceGraphic /></feMerge></filter></defs>\
         <rect width={W} height={H} fill=url(#space) />",
        graph.nodes.len(),
        graph.edges.len()
    );
    // A faint field of stars, fixed by position so it never jumps between visits.
    out.push_str("<g class=stars>");
    for i in 0..140u64 {
        let h = hash(&format!("star{i}"));
        let _ = write!(
            out,
            "<circle cx={:.0} cy={:.0} r={:.1} />",
            (h % 1200) as f64,
            ((h >> 16) % 760) as f64,
            0.4 + ((h >> 32) % 10) as f64 / 10.0
        );
    }
    out.push_str("</g><g class=edges>");
    for e in &graph.edges {
        let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str())) else {
            continue;
        };
        let ((x1, y1), (x2, y2)) = (pos[a], pos[b]);
        // A slight curve, so links between the same region do not stack on one line.
        let (mx, my) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0);
        let bend = if hash(&e.belief).is_multiple_of(2) { 0.12 } else { -0.12 };
        let (cx, cy) = (mx - (y2 - y1) * bend, my + (x2 - x1) * bend);
        let (colour, class) = edge_style(e);
        let _ = write!(
            out,
            "<a href=\"/ui/belief/{id}\"><path class=\"{class}\" d=\"M{x1:.1} {y1:.1} Q{cx:.1} {cy:.1} {x2:.1} {y2:.1}\" \
             stroke=\"{colour}\" /><title>{text}\n{basis} ({meaning}) · {standing}</title></a>",
            id = esc(&e.belief),
            text = esc(&format!("{}{}", if e.negated { "NOT: " } else { "" }, e.text)),
            basis = esc(&e.basis),
            meaning = basis_meaning(&e.basis),
            standing = esc(&e.standing),
        );
    }
    out.push_str("</g><g class=nodes>");
    let shown = placed_labels(graph, &pos, &degree);
    // Draw small things first so hubs sit on top.
    let mut order: Vec<usize> = (0..graph.nodes.len()).collect();
    order.sort_by_key(|&i| degree[i]);
    for i in order {
        let v = &graph.nodes[i];
        let (x, y) = pos[i];
        let d = degree[i] as f64;
        let r = match v.kind.as_str() {
            "self" => 15.0,
            "value" => 3.2,
            "project" => 6.5 + 2.0 * d.sqrt(),
            _ => 4.5 + 1.8 * d.sqrt(),
        };
        let href = match &v.entity {
            Some(id) => format!("/ui/brain?focus={}", id.simple()),
            None => graph
                .edges
                .iter()
                .find(|e| e.to == v.id)
                .map(|e| format!("/ui/belief/{}", e.belief))
                .unwrap_or_else(|| "/ui/brain".into()),
        };
        let labelled = shown[i];
        let label = label_of(v);
        let mut core = if v.kind == "self" {
            format!("<circle class=halo cx={x:.1} cy={y:.1} r=46 fill=url(#core) />")
        } else {
            String::new()
        };
        if focus == Some(v.id.as_str()) {
            let _ = write!(core, "<circle class=ring cx={x:.1} cy={y:.1} r={:.1} />", r + 9.0);
        }
        let _ = write!(
            out,
            "<a class=\"n k-{kind}\" href=\"{href}\">{core}<circle cx={x:.1} cy={y:.1} r={r:.1} fill=\"{colour}\" \
             filter=url(#glow) /><text class=\"{lc}\" x={x:.1} y={ty:.1}>{label}</text>\
             <title>{full} · {kind_title} · {deg} link{s}</title></a>",
            kind = esc(&v.kind),
            href = esc(&href),
            colour = node_colour(&v.kind),
            lc = if labelled { "lbl" } else { "lbl hide" },
            ty = y + r + 13.0,
            label = esc(&label),
            full = esc(&v.label),
            kind_title = esc(&v.kind),
            deg = degree[i],
            s = if degree[i] == 1 { "" } else { "s" },
        );
    }
    out.push_str("</g></svg>");
    out
}

/// The page's own styles: a wide layout and the graph's look and motion.
pub const STYLE: &str = "<style>\
.brain-wrap{position:relative;border-radius:14px;overflow:hidden;box-shadow:0 10px 40px #0005;margin:1rem 0;background:#05060f}\
.brain{display:block;width:100%;height:auto}.brain .stars circle{fill:#fff;opacity:.35}\
.brain .e{fill:none;stroke-width:1.3;stroke-opacity:.5;transition:stroke-opacity .15s,stroke-width .15s}\
.brain a:hover .e{stroke-opacity:1;stroke-width:3.2}.brain .inferred{stroke-dasharray:6 5;animation:flow 1.6s linear infinite}\
.brain .assumed{stroke-dasharray:2 4}.brain .disputed{stroke-width:2.2;stroke-opacity:.9;animation:throb 1.4s ease-in-out infinite}\
.brain .n circle{transition:transform .15s;transform-box:fill-box;transform-origin:center}\
.brain .n:hover circle{transform:scale(1.6)}.brain .halo{animation:pulse 3.2s ease-in-out infinite;pointer-events:none}\
.brain .lbl{font:600 11px system-ui,sans-serif;fill:#e8ecff;text-anchor:middle;paint-order:stroke;stroke:#05060f;\
stroke-width:3px;pointer-events:none}.brain .k-self .lbl{font-size:14px;fill:#ffe9a8}.brain .k-value .lbl{fill:#b8bfd3;font-weight:400}\
.brain .ring{fill:none;stroke:#fff;stroke-width:1.5;stroke-dasharray:3 4;animation:spin 12s linear infinite;\
transform-box:fill-box;transform-origin:center}@keyframes spin{to{transform:rotate(360deg)}}.brain .hide{opacity:0;transition:opacity .15s}.brain .n:hover .hide{opacity:1}\
@keyframes flow{to{stroke-dashoffset:-22}}@keyframes pulse{0%,100%{opacity:.55;transform:scale(.9)}50%{opacity:1;transform:scale(1.15)}}\
@keyframes throb{50%{stroke-opacity:.35}}.brain .halo{transform-box:fill-box;transform-origin:center}\
@media(prefers-reduced-motion:reduce){.brain *{animation:none!important;transition:none!important}}\
.brain-empty{padding:5rem 1rem;text-align:center;color:#aab}\
.brain-bar{position:absolute;left:.8rem;top:.7rem;right:.8rem;display:flex;gap:.5rem;flex-wrap:wrap;align-items:center;\
font-size:.82rem;color:#cfd6ff}.brain-bar a{color:#cfd6ff;text-decoration:none}\
.chip{display:inline-flex;align-items:center;gap:.35rem;padding:.15rem .6rem;border-radius:999px;background:#ffffff14;\
border:1px solid #ffffff22;backdrop-filter:blur(4px)}.chip.on{background:#ffffff33;border-color:#ffffff66}\
.dot{width:.6rem;height:.6rem;border-radius:50%;display:inline-block}\
.brain-note{position:absolute;left:.8rem;bottom:.6rem;font-size:.75rem;color:#8890b0}\
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(9rem,1fr));gap:.7rem;margin:1rem 0}\
.stat{background:#fff;border:1px solid #e1e6dd;border-radius:12px;padding:.7rem .9rem}.stat b{display:block;font-size:1.6rem;line-height:1.2}\
.stat span{font-size:.8rem;opacity:.7}.cards{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,19rem),1fr));gap:1rem}\
.card{background:#fff;border:1px solid #e1e6dd;border-radius:12px;padding:.4rem 1rem 1rem}.card h2{margin-top:.6rem}\
.stack{display:flex;height:.9rem;border-radius:999px;overflow:hidden;margin:.5rem 0 .7rem;background:#8882}\
.stack i{display:block;height:100%}.rows{list-style:none;padding:0;margin:0}.rows li{display:flex;gap:.5rem;align-items:center;\
padding:.18rem 0}.rows li .grow{flex:1}.meter{flex:1;height:.45rem;border-radius:999px;background:#8882;overflow:hidden}\
.meter i{display:block;height:100%;background:#7c9cff}.months{display:flex;align-items:flex-end;gap:4px;height:6rem;margin-top:.6rem}\
.months div{flex:1;display:flex;flex-direction:column;justify-content:flex-end;align-items:center;height:100%;font-size:.65rem;opacity:.85}\
.months i{display:block;width:100%;background:linear-gradient(#a78bfa,#7c9cff);border-radius:4px 4px 0 0;min-height:2px}\
.points li{margin:.35rem 0}@media(max-width:700px){.brain-bar,.brain-note{position:static;padding:.5rem .8rem}}</style>";

/// `2026-12` as `Dec 2026`.
fn month_name(m: &str) -> String {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match m.split_once('-').and_then(|(y, n)| Some((y, n.parse::<usize>().ok()?))) {
        Some((y, n)) if (1..=12).contains(&n) => format!("{} {y}", NAMES[n - 1]),
        _ => m.to_string(),
    }
}

fn pct(n: i64, total: i64) -> f64 {
    if total == 0 {
        0.0
    } else {
        n as f64 * 100.0 / total as f64
    }
}

/// The big numbers across the top.
pub fn stats(o: &Overview) -> String {
    let span = match (o.first_turn, o.last_turn) {
        (Some(a), Some(b)) => {
            let days = (b - a).num_days();
            if days >= 60 {
                format!("{} months", days / 30)
            } else {
                format!("{} days", days.max(1))
            }
        }
        _ => "—".into(),
    };
    let tile = |n: String, what: &str| format!("<div class=stat><b>{n}</b><span>{what}</span></div>");
    [
        tile(o.beliefs.to_string(), "things Orbit believes now"),
        tile(o.entities.to_string(), "people, tools and things"),
        tile(o.projects.to_string(), "projects"),
        tile(o.conversations.to_string(), "conversations and files"),
        tile(span, "of your history"),
        tile(o.open_reviews.to_string(), "waiting for you"),
    ]
    .concat()
}

/// Plain sentences about the memory: the high-level points.
pub fn points(o: &Overview) -> Vec<String> {
    let mut out = Vec::new();
    if o.beliefs == 0 {
        out.push("Orbit holds nothing yet. Connect an AI client and talk; what you say becomes memory.".into());
        return out;
    }
    let count = |name: &str, list: &[(String, i64)]| list.iter().find(|(b, _)| b == name).map_or(0, |(_, n)| *n);
    let (stated, observed, reported) = (
        count("stated", &o.by_basis),
        count("observed", &o.by_basis),
        count("reported", &o.by_basis),
    );
    let mut first = format!(
        "Orbit believes <b>{}</b> things about <b>{}</b> people, tools and things across <b>{}</b> projects",
        o.beliefs, o.entities, o.projects
    );
    if let (Some(a), Some(b)) = (o.first_turn, o.last_turn) {
        let _ = write!(
            first,
            ", learnt from {} conversations and files between {} and {}",
            o.conversations,
            a.format("%-d %b %Y"),
            b.format("%-d %b %Y")
        );
    }
    out.push(format!("{first}."));
    out.push(format!(
        "<b>{:.0}%</b> rests on your own words or your own files; {:.0}% was relayed by an AI without your exact words.",
        pct(stated + observed, o.beliefs),
        pct(reported, o.beliefs)
    ));
    let inferred = count("inferred", &o.by_basis);
    if inferred > 0 {
        out.push(format!(
            "Orbit has made <b>{inferred}</b> guess{} about you from choices you keep making. \
             It never tells an AI these as fact until you confirm them.",
            if inferred == 1 { "" } else { "es" }
        ));
    }
    let disputed = count("disputed", &o.by_standing);
    if disputed > 0 {
        out.push(format!(
            "<b class=warn>{disputed}</b> belief{} disputed: two sources disagree and only you can settle it.",
            if disputed == 1 { " is" } else { "s are" }
        ));
    }
    let confirmed = count("confirmed", &o.by_standing);
    out.push(format!(
        "You have confirmed <b>{confirmed}</b> belief{} yourself.",
        if confirmed == 1 { "" } else { "s" }
    ));
    if !o.hubs.is_empty() {
        let names: Vec<String> = o
            .hubs
            .iter()
            .filter(|h| h.2 != "self")
            .take(3)
            .map(|(id, name, _, n)| format!("<a href=\"/ui/brain?focus={}\">{}</a> ({n})", id.simple(), esc(name)))
            .collect();
        if !names.is_empty() {
            out.push(format!("Orbit knows the most about {}.", names.join(", ")));
        }
    }
    if let Some((kind, n)) = o.by_kind.first() {
        out.push(format!(
            "The largest part of your memory is <b>{}</b> ({n} beliefs).",
            esc(&kind_name(kind))
        ));
    }
    if o.changed > 0 {
        out.push(format!(
            "Orbit has kept <b>{}</b> older belief{} that later changed, so it can tell you what was true when.",
            o.changed,
            if o.changed == 1 { "" } else { "s" }
        ));
    }
    if let Some((month, n)) = o.by_month.iter().max_by_key(|(_, n)| *n) {
        out.push(format!(
            "Your busiest month for new memory was {} ({n} beliefs).",
            esc(&month_name(month))
        ));
    }
    out
}

/// The cards under the graph.
pub fn cards(o: &Overview) -> String {
    let mut out = String::from("<div class=cards>");
    // Where it comes from.
    let total: i64 = o.by_basis.iter().map(|(_, n)| n).sum();
    let bar: String = o
        .by_basis
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(b, n)| {
            format!(
                "<i style=\"width:{:.2}%;background:{}\" title=\"{b}: {n}\"></i>",
                pct(*n, total),
                basis_colour(b)
            )
        })
        .collect();
    let rows: String = o
        .by_basis
        .iter()
        .map(|(b, n)| {
            format!(
                "<li><a href=\"/ui/brain?basis={b}\"><span class=dot style=\"background:{}\"></span></a>\
                 <span class=grow><a href=\"/ui/brain?basis={b}\">{b}</a> <span class=muted>{}</span></span><b>{n}</b></li>",
                basis_colour(b),
                basis_meaning(b)
            )
        })
        .collect();
    let _ = write!(
        out,
        "<div class=card><h2>Where it comes from</h2><div class=stack>{bar}</div><ul class=rows>{rows}</ul></div>"
    );
    // What it is about.
    let top = o.by_kind.first().map_or(1, |(_, n)| *n).max(1);
    let kinds: String = o
        .by_kind
        .iter()
        .take(8)
        .map(|(k, n)| {
            format!(
                "<li><span style=\"width:9.5rem\">{}</span><span class=meter><i style=\"width:{:.1}%\"></i></span><b>{n}</b></li>",
                esc(&kind_name(k)),
                *n as f64 * 100.0 / top as f64
            )
        })
        .collect();
    let _ = write!(
        out,
        "<div class=card><h2>What it is about</h2><ul class=rows>{kinds}</ul></div>"
    );
    // Most connected.
    let hubs: String = o
        .hubs
        .iter()
        .map(|(id, name, kind, n)| {
            format!(
                "<li><span class=dot style=\"background:{}\"></span><span class=grow>\
                 <a href=\"/ui/brain?focus={}\">{}</a> <span class=muted>{}</span></span><b>{n}</b></li>",
                node_colour(kind),
                id.simple(),
                esc(if kind == "self" { "You" } else { name }),
                esc(kind)
            )
        })
        .collect();
    let _ = write!(
        out,
        "<div class=card><h2>Most connected</h2><ul class=rows>{hubs}</ul></div>"
    );
    // Trust.
    let standing: String = o
        .by_standing
        .iter()
        .map(|(s, n)| {
            let meaning = match s.as_str() {
                "confirmed" => "you said so again",
                "unconfirmed" => "said once",
                _ => "sources disagree",
            };
            format!(
                "<li><span class=grow>{s} <span class=muted>{meaning}</span></span><b{}>{n}</b></li>",
                if s == "disputed" && *n > 0 { " class=warn" } else { "" }
            )
        })
        .collect();
    let _ = write!(
        out,
        "<div class=card><h2>How settled it is</h2><ul class=rows>{standing}\
         <li><span class=grow>changed over time <span class=muted>older versions kept</span></span><b>{}</b></li>\
         <li><span class=grow><a href=\"/ui/review\">waiting for your review</a></span><b>{}</b></li></ul></div>",
        o.changed, o.open_reviews
    );
    // Growth.
    if !o.by_month.is_empty() {
        let max = o.by_month.iter().map(|(_, n)| *n).max().unwrap_or(1).max(1);
        let bars: String = o
            .by_month
            .iter()
            .map(|(m, n)| {
                format!(
                    "<div title=\"{}: {n}\"><i style=\"height:{:.0}%\"></i>{}</div>",
                    esc(&month_name(m)),
                    *n as f64 * 100.0 / max as f64,
                    esc(month_name(m).get(..3).unwrap_or(m))
                )
            })
            .collect();
        let _ = write!(
            out,
            "<div class=card><h2>How it grew</h2><p class=muted style=\"margin:0\">Beliefs by the month they became true, \
             last 12 months with any</p><div class=months>{bars}</div></div>"
        );
    }
    out.push_str("</div>");
    out
}

/// The chips over the graph: filter by basis, and leave a focus.
pub fn bar(basis: Option<&str>, focus: Option<(&str, &str)>, shown: usize, omitted: i64) -> String {
    let mut out = String::from("<div class=brain-bar>");
    if let Some((id, name)) = focus {
        let _ = write!(
            out,
            "<span class=\"chip on\">Around <b>{}</b></span><a class=chip href=\"/ui/about/{}\">Everything about it</a>\
             <a class=chip href=\"/ui/brain\">← Whole brain</a>",
            esc(name),
            esc(id)
        );
    }
    let _ = write!(
        out,
        "<a class=\"chip{}\" href=\"/ui/brain{}\">All</a>",
        if basis.is_none() { " on" } else { "" },
        focus.map(|(id, _)| format!("?focus={}", query(id))).unwrap_or_default()
    );
    for b in ["stated", "observed", "reported", "inferred", "assumed"] {
        let href = match focus {
            Some((id, _)) => format!("/ui/brain?basis={b}&amp;focus={}", query(id)),
            None => format!("/ui/brain?basis={b}"),
        };
        let _ = write!(
            out,
            "<a class=\"chip{}\" href=\"{href}\" title=\"{}\"><span class=dot style=\"background:{}\"></span>{b}</a>",
            if basis == Some(b) { " on" } else { "" },
            basis_meaning(b),
            basis_colour(b)
        );
    }
    out.push_str("</div>");
    let more = if omitted > 0 {
        format!(" · {omitted} more not drawn; click a node to explore around it")
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<div class=brain-note>{shown} beliefs drawn{more} · hover for what each says · click a link to open it</div>"
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_memory::{GraphEdge, GraphNode};

    fn node(id: &str, kind: &str) -> GraphNode {
        GraphNode {
            id: id.into(),
            label: format!("<{id}>"),
            kind: kind.into(),
            entity: None,
        }
    }

    fn edge(from: &str, to: &str, basis: &str) -> GraphEdge {
        GraphEdge {
            belief: format!("bl_{from}{to}"),
            from: from.into(),
            to: to.into(),
            predicate: "uses".into(),
            text: "a \"quoted\" <thing>".into(),
            basis: basis.into(),
            standing: "unconfirmed".into(),
            negated: false,
        }
    }

    #[test]
    fn the_layout_stays_on_the_canvas_and_is_the_same_every_time() {
        let graph = BrainGraph {
            nodes: vec![
                node("me", "self"),
                node("p", "project"),
                node("t", "technology"),
                node("v:1", "value"),
            ],
            edges: vec![
                edge("me", "p", "stated"),
                edge("p", "t", "observed"),
                edge("p", "v:1", "reported"),
            ],
            omitted: 0,
        };
        let a = layout(&graph);
        assert_eq!(a, layout(&graph));
        for (x, y) in &a {
            assert!((0.0..=W).contains(x) && (0.0..=H).contains(y), "{x},{y}");
        }
        // Linked things end up nearer each other than the farthest pair.
        let d = |i: usize, j: usize| ((a[i].0 - a[j].0).powi(2) + (a[i].1 - a[j].1).powi(2)).sqrt();
        assert!(d(1, 3) < d(0, 3));
    }

    #[test]
    fn the_drawing_escapes_every_name_and_marks_guesses() {
        let graph = BrainGraph {
            nodes: vec![node("me", "self"), node("t", "technology")],
            edges: vec![edge("me", "t", "inferred")],
            omitted: 0,
        };
        let s = svg(&graph, None);
        assert!(!s.contains("<thing>") && s.contains("&lt;thing&gt;"));
        assert!(s.contains("class=\"e inferred\""));
        assert!(!s.contains("<script"));
    }

    #[test]
    fn an_empty_brain_says_so() {
        assert!(svg(&BrainGraph::default(), None).contains("Nothing in memory yet"));
        assert!(points(&Overview::default())[0].contains("holds nothing yet"));
    }
}
