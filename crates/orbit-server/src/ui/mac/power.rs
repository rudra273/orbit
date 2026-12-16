//! Snapshot values are read only by Check performance. macOS owns the sleep
//! assertion and its timer, so Orbit never polls the battery or power source.
use super::{AppState, Arc, HeaderMap, RawForm, Redirect, Response, State, StatusCode, checked_mac, esc, stop_page};
use axum::response::IntoResponse;
use serde::Deserialize;
use tokio::process::{Child, Command};

#[derive(Deserialize)]
pub(super) struct Power {
    percent: Option<u8>,
    charging: Option<bool>,
    source: Option<String>,
    closed: Option<bool>,
    #[serde(rename = "externalDisplay")]
    external_display: Option<bool>,
}

impl Power {
    pub(super) fn render(&self) -> String {
        let battery = self.percent.map_or_else(|| "Unavailable".into(), |n| format!("{n}%"));
        let source = esc(self.source.as_deref().unwrap_or("Unknown source"));
        let charge = match self.charging {
            Some(true) => " · Charging",
            Some(false) if self.source.as_deref() == Some("AC Power") => " · Not charging",
            _ => "",
        };
        let lid = match self.closed {
            Some(true) => "Lid closed",
            Some(false) => "Lid open",
            None => "Lid status unavailable",
        };
        let display = match self.external_display {
            Some(true) => "External display connected",
            Some(false) => "No external display",
            None => "Display status unavailable",
        };
        format!(
            "<div class=metric-card><span class=metric-label>Battery</span><b>{battery}</b><span class=metric-sub>{source}{charge}</span></div>\
             <div class=metric-card><span class=metric-label>Hardware</span><b style=\"font-size:1.05rem\">{lid}</b><span class=metric-sub>{display}</span></div>"
        )
    }
}

const MODES: [(&str, &str, &str); 3] = [
    ("ac", "Plugged in only", "-s"),
    ("any", "Power or battery", "-i"),
    ("display", "Power or battery + keep display on", "-di"),
];
const DURATIONS: [(u32, &str); 6] = [
    (15, "15 minutes"),
    (30, "30 minutes"),
    (60, "1 hour"),
    (120, "2 hours"),
    (480, "8 hours"),
    (0, "Until turned off"),
];

pub(super) struct Awake {
    process: Child,
    mode: &'static str,
    minutes: u32,
    until: Option<chrono::DateTime<chrono::Local>>,
}

pub(super) fn active(slot: &mut Option<Awake>) -> Option<&mut Awake> {
    if let Some(wake) = slot
        && matches!(wake.process.try_wait(), Ok(Some(_)))
    {
        *slot = None;
    }
    slot.as_mut()
}

pub(super) fn panel(s: &AppState, csrf: &str) -> String {
    if !cfg!(target_os = "macos") {
        return String::new();
    }
    let mut slot = s.mac.awake.lock().unwrap();
    let current = active(&mut slot);
    let (mode, minutes, status, toggle) = match current {
        Some(wake) => {
            let end = wake.until.map_or_else(
                || "until turned off".into(),
                |t| format!("until {}", t.format("%d %b %H:%M %Z")),
            );
            let label = MODES.iter().find(|m| m.0 == wake.mode).unwrap().1;
            (wake.mode, wake.minutes, format!("On · {label} · {end}"), "Turn off")
        }
        None => ("ac", 60, "Off".into(), "Turn on"),
    };
    let on = slot.is_some();
    drop(slot);
    let options = MODES
        .iter()
        .map(|(id, label, _)| {
            let select = if *id == mode { " selected" } else { "" };
            format!("<option value='{id}'{select}>{label}</option>")
        })
        .collect::<String>();
    let durations = DURATIONS
        .iter()
        .map(|(n, label)| {
            let select = if *n == minutes { " selected" } else { "" };
            format!("<option value='{n}'{select}>{label}</option>")
        })
        .collect::<String>();
    let action = if on { "off" } else { "on" };
    let pill_cls = if on { "pill ok" } else { "pill" };
    let update = if on {
        "<button class=secondary name=action value=update>Apply and restart timer</button>"
    } else {
        ""
    };
    format!(
        "<section id=awake class='panel mac-awake'>\
         <div class=panel-head><h2>Keep awake</h2><span class=\"{pill_cls}\">{status}</span></div>\
         <form method=post action='/ui/mac/awake'><input type=hidden name=csrf value=\"{}\">\
         <div class=mac-settings><label>Power mode<select name=mode>{options}</select></label>\
         <label>Duration<select name=minutes>{durations}</select></label></div>\
         <div class=actions><button role=switch aria-checked={on} aria-label='Keep awake' name=action value={action}>{toggle}</button>{update}</div></form>\
         <p class=muted style=\"margin-top:.85rem;font-size:.82rem\">For standard clamshell use, connect power, an external display, keyboard, and mouse. Use Closed-lid mode for headless lid-closed operation.</p></section>",
        esc(csrf)
    )
}

pub(super) async fn change(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let fields = match checked_mac(&s, &headers, &body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let mut slot = s.mac.awake.lock().unwrap();
    let on = active(&mut slot).is_some();
    let action = fields.get("action").map(String::as_str);
    let done = || Redirect::to("/ui/mac#awake").into_response();
    if action == Some("off") {
        if let Some(wake) = slot.as_mut()
            && wake.process.start_kill().is_err()
        {
            return stop_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not release Keep awake",
                "Try again.",
            );
        }
        *slot = None;
        return done();
    }
    if !matches!((action, on), (Some("on"), false) | (Some("update"), true)) {
        return stop_page(
            StatusCode::CONFLICT,
            "Refresh My Mac",
            "The Keep awake setting has changed.",
        );
    }
    #[cfg(target_os = "macos")]
    if s.mac.lid.lock().unwrap().busy() {
        return stop_page(
            StatusCode::CONFLICT,
            "Closed-lid mode active",
            "Turn off closed-lid mode first.",
        );
    }
    let mode = fields.get("mode").map(String::as_str);
    let minutes = fields.get("minutes").and_then(|v| v.parse::<u32>().ok());
    let Some(&(mode, _, flag)) = MODES.iter().find(|m| Some(m.0) == mode) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(minutes) = minutes.filter(|n| DURATIONS.iter().any(|d| d.0 == *n)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mut command = Command::new("/usr/bin/caffeinate");
    command
        .env_clear()
        .kill_on_drop(true)
        .arg(flag)
        .arg("-w")
        .arg(std::process::id().to_string());
    let until = (minutes > 0).then(|| {
        command.arg("-t").arg((minutes * 60).to_string());
        chrono::Local::now() + chrono::Duration::minutes(minutes.into())
    });
    match command.spawn() {
        Ok(process) => {
            *slot = Some(Awake {
                process,
                mode,
                minutes,
                until,
            });
            done()
        }
        Err(_) => stop_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Keep awake unavailable",
            "Orbit could not start macOS caffeinate.",
        ),
    }
}
