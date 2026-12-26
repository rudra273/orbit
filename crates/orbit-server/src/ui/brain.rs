//! The brain page: every current belief drawn as a graph, and what the memory holds in numbers.
//!
//! The layout is computed here, on the server, with a force-directed pass
//! (Fruchterman–Reingold: linked things pull together, everything pushes apart, a gentle pull
//! keeps it centred) and drawn as inline SVG. No script runs. Choosing a node redraws the graph
//! around it, choosing a link opens the belief, and zoom is a set of radio buttons that CSS reads:
//! the drawing grows inside a scrolling frame, which starts on the chosen node.

use super::{
    components::{basis_word, folded},
    page::{esc, query},
};
use orbit_memory::{BrainGraph, GraphEdge, Overview};
use std::collections::HashMap;
use std::fmt::Write;

const W: f64 = 1100.0;
const H: f64 = 840.0;

/// CSS token colour for each kind of entity node.
fn node_colour(kind: &str) -> &'static str {
    match kind {
        "self" => "var(--node-self)",
        "project" => "var(--node-project)",
        "person" => "var(--node-person)",
        "technology" => "var(--node-technology)",
        "service" => "var(--node-service)",
        "value" => "var(--node-value)",
        _ => "var(--node-other)",
    }
}

/// CSS token colour for each epistemic basis; disputed beliefs use `--basis-disputed`.
pub fn basis_colour(basis: &str) -> &'static str {
    match basis {
        "stated" => "var(--basis-stated)",
        "observed" => "var(--basis-observed)",
        "reported" => "var(--basis-reported)",
        "inferred" => "var(--basis-inferred)",
        _ => "var(--basis-assumed)",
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

    let margin = 74.0;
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
/// label already placed. `size` is how much larger than normal the labels are drawn. The rest
/// show theirs on hover.
fn placed_labels(graph: &BrainGraph, pos: &[(f64, f64)], degree: &[usize], size: f64) -> Vec<bool> {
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
        let half = label_of(&graph.nodes[i]).chars().count() as f64 * 3.5 * size + 4.0;
        let r = 5.0 + 1.8 * (degree[i] as f64).sqrt();
        let b = (x - half, y + r + 2.0, x + half, y + r + 2.0 + 16.0 * size);
        let inside = size == 1.0 || (b.0 >= 0.0 && b.2 <= W);
        if inside && boxes.iter().all(|o| b.2 < o.0 || b.0 > o.2 || b.3 < o.1 || b.1 > o.3) {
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
        "var(--basis-disputed)"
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

fn edge_source(e: &GraphEdge) -> String {
    match e.standing.as_str() {
        "disputed" => format!("{} · sources disagree", basis_word(&e.basis)),
        "confirmed" => format!("{} · confirmed by you", basis_word(&e.basis)),
        _ => basis_word(&e.basis).into(),
    }
}

/// The graph as inline SVG, styled dynamically via Orbit's Light/Dark CSS custom properties.
pub fn svg(graph: &BrainGraph, focus: Option<&str>) -> String {
    if graph.nodes.is_empty() {
        return "<p class=empty>Nothing in memory yet. Connect an AI app and talk to it; what you tell it \
                lands here.</p>"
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
        "<svg class=brain viewBox=\"0 0 {W} {H}\" role=group aria-label=\"Your memory as a graph: {} things, {} beliefs\">\
         <defs>\
           <pattern id=brain-dots width=24 height=24 patternUnits=userSpaceOnUse>\
             <circle cx=2 cy=2 r=1 fill=\"var(--brain-grid)\" />\
           </pattern>\
         </defs>\
         <rect width={W} height={H} fill=\"var(--brain-bg)\" />\
         <rect width={W} height={H} fill=\"url(#brain-dots)\" />",
        graph.nodes.len(),
        graph.edges.len()
    );
    out.push_str("<g class=edges>");
    for e in &graph.edges {
        let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str())) else {
            continue;
        };
        let ((x1, y1), (x2, y2)) = (pos[a], pos[b]);
        let (mx, my) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0);
        let bend = if hash(&e.belief).is_multiple_of(2) { 0.12 } else { -0.12 };
        let (cx, cy) = (mx - (y2 - y1) * bend, my + (x2 - x1) * bend);
        let (colour, class) = edge_style(e);
        let _ = write!(
            out,
            "<a href=\"/ui/belief/{id}\" tabindex=-1><path class=\"{class}\" d=\"M{x1:.1} {y1:.1} Q{cx:.1} {cy:.1} {x2:.1} {y2:.1}\" \
             stroke=\"{colour}\" /><title>{text}\n{source}</title></a>",
            id = esc(&e.belief),
            text = esc(&format!("{}{}", if e.negated { "NOT: " } else { "" }, e.text)),
            source = edge_source(e),
        );
    }
    out.push_str("</g><g class=nodes>");
    let shown = placed_labels(graph, &pos, &degree, 1.0);
    // A phone shows the whole map at a third of its size, so only a few large labels are readable.
    let large = placed_labels(graph, &pos, &degree, 3.4);
    let mut order: Vec<usize> = (0..graph.nodes.len()).collect();
    // Named things are drawn last, so no circle covers a name.
    order.sort_by_key(|&i| (large[i], shown[i], degree[i]));
    for i in order {
        let v = &graph.nodes[i];
        let (x, y) = pos[i];
        let d = degree[i] as f64;
        let r = match v.kind.as_str() {
            "self" => 15.0,
            "value" => 4.2,
            "project" => 7.0 + 2.0 * d.sqrt(),
            _ => 5.2 + 1.8 * d.sqrt(),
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
            format!("<circle class=halo cx={x:.1} cy={y:.1} r=34 fill=\"var(--brain-self-glow)\" />")
        } else {
            String::new()
        };
        if focus == Some(v.id.as_str()) {
            let _ = write!(core, "<circle class=ring cx={x:.1} cy={y:.1} r={:.1} />", r + 8.5);
        }
        let _ = write!(
            out,
            "<a class=\"n k-{kind}\" href=\"{href}\">{core}<circle class=hit cx={x:.1} cy={y:.1} r={hit:.1} /><circle cx={x:.1} cy={y:.1} r={r:.1} fill=\"{colour}\" stroke=\"var(--brain-bg)\" stroke-width=1.8 />\
             <text class=\"{lc}\" x={x:.1} y={ty:.1}>{label}</text>\
             <title>{full} · {deg} link{s}</title></a>",
            kind = esc(&v.kind),
            href = esc(&href),
            // Small neighbours sit close together, so only named things get a wide touch area.
            hit = if labelled || large[i] { 24.0 } else { r + 5.0 },
            colour = node_colour(&v.kind),
            lc = match (labelled, large[i]) {
                (_, true) => "lbl top",
                (true, _) => "lbl",
                _ => "lbl hide",
            },
            ty = y + r + 14.0,
            label = esc(&label),
            full = esc(&v.label),
            deg = degree[i],
            s = if degree[i] == 1 { "" } else { "s" },
        );
    }
    out.push_str("</g></svg>");
    let centre = graph
        .nodes
        .iter()
        .position(|v| focus == Some(v.id.as_str()))
        .or_else(|| graph.nodes.iter().position(|v| v.kind == "self"))
        .map_or((W / 2.0, H / 2.0), |i| pos[i]);
    let zoom: String = [("fit", "Fit"), ("closer", "Closer"), ("closest", "Closest")]
        .into_iter()
        .map(|(id, label)| {
            format!(
                "<label><input type=radio name=zoom id=zoom-{id}{}>{label}</label>",
                if id == "fit" { " checked" } else { "" }
            )
        })
        .collect();
    format!(
        "<div class=map><div class=map-frame tabindex=0 role=group aria-label=\"Map. Scroll to move around it.\">\
         <div class=map-plane>{out}<i class=map-centre style=\"left:{:.1}%;top:{:.1}%\" aria-hidden=true></i></div></div>\
         <div class=map-zoom role=radiogroup aria-label=Zoom>{zoom}</div></div>",
        centre.0 / W * 100.0,
        centre.1 / H * 100.0,
    )
}

/// Everything drawn around one thing, as a list: easier to tap than lines, and readable aloud.
pub fn around(graph: &BrainGraph, focus: &str) -> String {
    let rows: Vec<String> = graph
        .edges
        .iter()
        .filter(|e| e.from == focus || e.to == focus)
        .map(|e| {
            format!(
                "<li><a class=row href=\"/ui/belief/{}\"><span class=\"basis-dot b-{}\" aria-hidden=true></span>\
                 <span class=row-text><span class=row-title>{}{}</span><span class=row-support>{}</span></span></a></li>",
                esc(&e.belief),
                esc(if e.standing == "disputed" { "disputed" } else { &e.basis }),
                if e.negated { "Not: " } else { "" },
                esc(&e.text),
                edge_source(e),
            )
        })
        .collect();
    if rows.is_empty() {
        "<p class=empty>Nothing with this source is connected to it.</p>".into()
    } else {
        folded(&rows, "memories")
    }
}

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
        tile(o.beliefs.to_string(), "memories"),
        tile(o.entities.to_string(), "people, tools and things"),
        tile(o.projects.to_string(), "projects"),
        tile(o.conversations.to_string(), "conversations and files"),
        tile(span, "of history"),
        tile(o.open_reviews.to_string(), "waiting for you"),
    ]
    .concat()
}

/// Plain sentences about the memory: the high-level points.
pub fn points(o: &Overview) -> Vec<String> {
    let mut out = Vec::new();
    if o.beliefs == 0 {
        out.push("Orbit holds nothing yet. Connect an AI app and talk; what you say becomes memory.".into());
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
        "<b>{:.0}%</b> rests on your own words or your own files; {:.0}% was reported by an AI without your exact words.",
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

/// The analytics cards under the graph.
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
                "<i style=\"width:{:.2}%;background:{}\" title=\"{}: {n}\"></i>",
                pct(*n, total),
                basis_colour(b),
                basis_word(b)
            )
        })
        .collect();
    let rows: String = o
        .by_basis
        .iter()
        .map(|(b, n)| {
            format!(
                "<li><a href=\"/ui/brain?basis={b}\"><span class=dot style=\"background:{}\"></span></a>\
                 <span class=grow><a href=\"/ui/brain?basis={b}\">{}</a></span><b>{n}</b></li>",
                basis_colour(b),
                basis_word(b)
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
                "<li><span class=meter-name>{}</span><span class=meter><i style=\"width:{:.1}%\"></i></span><b>{n}</b></li>",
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
                 <a href=\"/ui/brain?focus={}\">{}</a> <span class=block-note>{}</span></span><b>{n}</b></li>",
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
            let name = match s.as_str() {
                "confirmed" => "Confirmed by you",
                "unconfirmed" => "Said once",
                _ => "Sources disagree",
            };
            format!(
                "<li><span class=grow>{name}</span><b{}>{n}</b></li>",
                if s == "disputed" && *n > 0 { " class=warn" } else { "" }
            )
        })
        .collect();
    let _ = write!(
        out,
        "<div class=card><h2>How settled it is</h2><ul class=rows>{standing}\
         <li><span class=grow>Changed over time</span><b>{}</b></li>\
         <li><span class=grow><a href=\"/ui/review\">Waiting for your answer</a></span><b>{}</b></li></ul></div>",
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
                    "<div title=\"{}: {n}\"><i style=\"height:{:.0}%\"></i><span>{}</span></div>",
                    esc(&month_name(m)),
                    *n as f64 * 100.0 / max as f64,
                    esc(month_name(m).get(..3).unwrap_or(m))
                )
            })
            .collect();
        let _ = write!(
            out,
            "<div class=card><h2>How it grew</h2><p class=block-note>Memories by the month they became true, last 12 active months</p><div class=months>{bars}</div></div>"
        );
    }
    out.push_str("</div>");
    out
}

/// Where the shown memories come from. One row that scrolls sideways on a phone.
pub fn filters(basis: Option<&str>, focus: Option<&str>) -> String {
    let link = |value: Option<&str>, label: &str, dot: String| {
        let query: Vec<String> = [
            value.map(|b| format!("basis={b}")),
            focus.map(|id| format!("focus={}", query(id))),
        ]
        .into_iter()
        .flatten()
        .collect();
        format!(
            "<a class=\"chip{}\" href=\"/ui/brain{}{}\"{}>{dot}{label}</a>",
            if basis == value { " on" } else { "" },
            if query.is_empty() { "" } else { "?" },
            query.join("&amp;"),
            if basis == value { " aria-current=true" } else { "" },
        )
    };
    let mut out = String::from("<nav class=\"chips chips-scroll\" aria-label=\"Where memories come from\">");
    out += &link(None, "All", String::new());
    for b in ["stated", "observed", "reported", "inferred", "assumed"] {
        let dot = format!("<span class=dot style=\"background:{}\"></span>", basis_colour(b));
        out += &link(Some(b), basis_word(b), dot);
    }
    out + "</nav>"
}

/// The things with the most memories, as shortcuts into the map.
pub fn hubs(o: &Overview, current: Option<&str>, basis: Option<&str>) -> String {
    if o.hubs.is_empty() {
        return String::new();
    }
    let mut out = String::from("<nav class=\"chips chips-scroll\" aria-label=\"Most connected\">");
    for (id, name, kind, n) in o.hubs.iter().take(10) {
        let id = id.simple().to_string();
        let on = current == Some(id.as_str());
        let _ = write!(
            out,
            "<a class=\"chip{}\" href=\"/ui/brain?focus={id}{}\"><span class=dot style=\"background:{}\"></span>{} <span class=chip-count>{n}</span></a>",
            if on { " on" } else { "" },
            basis.map(|b| format!("&amp;basis={b}")).unwrap_or_default(),
            node_colour(kind),
            esc(if kind == "self" { "You" } else { name }),
        );
    }
    out + "</nav>"
}

/// What is drawn, and how to use it.
pub fn note(shown: usize, omitted: i64) -> String {
    let more = if omitted > 0 {
        format!(", {omitted} more not drawn")
    } else {
        String::new()
    };
    format!(
        "<p class=block-note>{shown} {}{more}. Tap a circle to see what connects to it.</p>",
        if shown == 1 { "memory" } else { "memories" }
    )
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
