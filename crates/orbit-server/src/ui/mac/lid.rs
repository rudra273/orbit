//! The web process never runs sudo. A root-owned LaunchDaemon enforces
//! limits independently and restores sleep when this socket goes away.
use super::{AppState, Arc, HeaderMap, RawForm, Redirect, Response, State, StatusCode, checked_mac, esc, stop_page};
use axum::response::IntoResponse;
use std::{sync::Mutex, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::oneshot,
    time::timeout,
};

const SOCKET: &str = "/var/run/orbit-lid.sock";
const WAIT: Duration = Duration::from_secs(5);
type Stop = oneshot::Sender<oneshot::Sender<bool>>;

#[derive(Default)]
pub(super) struct Lid {
    stop: Option<Stop>,
    restoring: bool,
    status: String,
}

impl Lid {
    pub(super) fn busy(&self) -> bool {
        self.restoring || self.stop.is_some()
    }
}

pub(super) fn panel(s: &AppState, csrf: &str) -> String {
    let lid = s.mac.lid.lock().unwrap();
    let status = if lid.status.is_empty() { "Off" } else { &lid.status };
    let pill_cls = if lid.busy() { "pill ok" } else { "pill" };
    let controls = if lid.restoring {
        String::new()
    } else if lid.busy() {
        "<div class=actions><button class=btn-danger name=action value=off>Turn off and restore sleep</button></div>"
            .to_owned()
    } else {
        let start = if std::path::Path::new(SOCKET).exists() {
            "<label style=\"margin-bottom:.85rem\"><input type=checkbox name=ready value=yes required> My Mac is locked or attended and on a hard, ventilated surface.</label>\
             <div class=actions><button name=action value=on>Start closed-lid mode</button></div>"
        } else {
            "<div class=callout>One-time Mac setup required. Run <code>make lid-install</code> in the Orbit repository and approve the administrator prompt, then refresh.</div>"
        };
        format!(
            "<div class=mac-settings>\
               <label>Power mode<select name=mode><option value=battery selected>Power or battery</option>\
                 <option value=ac>Plugged in only</option></select></label>\
               <label>Stop after<select name=minutes><option value=15>15 minutes</option>\
                 <option value=30>30 minutes</option><option value=60>1 hour</option>\
                 <option value=120>2 hours</option><option value=180>3 hours</option>\
                 <option value=240>4 hours (plugged in only)</option></select></label>\
               <label>Battery cutoff (10–95%)<input type=number name=floor min=10 max=95 value=20 required></label>\
               <label>Thermal cutoff (60–70 °C)<input type=number name=ceiling min=60 max=70 value=65 required></label>\
             </div>{start}"
        )
    };
    format!(
        "<section class='panel mac-awake' id=lid>\
         <div class=panel-head><h2>Closed-lid mode</h2><span class=\"{pill_cls}\" role=status>{}</span></div>\
         <p style=\"font-size:.88rem\">Temporarily disables system sleep. Lock your Mac before closing it — never put it in a bag while enabled.</p>\
         <form method=post action='/ui/mac/lid'><input type=hidden name=csrf value=\"{}\">{controls}</form>\
         <p class=muted style=\"margin-top:.85rem;font-size:.82rem\">Battery mode allows up to 3 h; plugged-in allows up to 4 h and stops on unplug. Stops automatically on high temp, missing sensors, or helper disconnect. Turn off Keep awake first. <a href='/ui/mac#lid'>Refresh status</a></p>\
         </section>",
        esc(status),
        esc(csrf)
    )
}

// Codes shared with ResultCode in mac/lid.swift.
fn message(code: u8) -> &'static str {
    match code {
        2 => "Off · Normal sleep restored.",
        3 => "Off · Timer ended.",
        4 => "Off · Battery reached the selected cutoff.",
        5 => "Off · Connect power or explicitly allow battery use.",
        6 => "Off · Mac is too warm. Let it cool down.",
        7 => "Off · Required battery or temperature readings unavailable.",
        8 => "Another setting already disabled sleep. Orbit left it unchanged.",
        9 => "Could not verify the sleep setting. Check pmset -g on the Mac.",
        10 => "Sleep restoration failed. Recovery is pending. Open the lid and check pmset -g immediately.",
        11 => "Off · Orbit lost its connection to the helper.",
        _ => "Helper unavailable. Check SleepDisabled with pmset -g on the Mac before closing the lid.",
    }
}

async fn exchange(stream: &mut UnixStream, command: &[u8]) -> u8 {
    timeout(WAIT, async {
        stream.write_all(command).await?;
        stream.read_u8().await
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(0)
}

async fn supervise(
    state: Arc<Mutex<Lid>>,
    mut stop: oneshot::Receiver<oneshot::Sender<bool>>,
    request: [u8; 4],
    started: oneshot::Sender<()>,
    socket: &str,
) {
    let mut ack = None;
    let mut code = 0;
    if let Ok(Ok(mut stream)) = timeout(WAIT, UnixStream::connect(socket)).await {
        let [_, command, floor, ceiling] = request;
        code = exchange(&mut stream, &request).await;
        if code == 1 {
            let minutes = match command & 127 {
                3 => 180_i64,
                4 => 240,
                n => i64::from(n),
            };
            let mode = if command & 128 == 0 {
                "Plugged in only"
            } else {
                "Battery allowed"
            };
            let end = chrono::Local::now() + chrono::Duration::minutes(minutes);
            let mut lid = state.lock().unwrap();
            if !lid.restoring {
                lid.status = format!(
                    "On · {mode} · {floor}% battery · {ceiling} °C · until {}",
                    end.format("%d %b %H:%M %Z")
                );
            }
            let _ = started.send(());
        }
        while code == 1 {
            tokio::select! {
                reply = &mut stop => {
                    ack = reply.ok();
                    code = exchange(&mut stream, &[0]).await;
                    break;
                }
                result = stream.read_u8() => { code = result.unwrap_or(0); break; }
                _ = tokio::time::sleep(Duration::from_secs(2)) => {
                    code = exchange(&mut stream, &[1]).await;
                }
            }
        }
    }
    let mut lid = state.lock().unwrap();
    lid.status = message(code).to_owned();
    lid.stop = None;
    lid.restoring = false;
    if let Some(reply) = ack {
        let _ = reply.send(matches!(code, 2..=7 | 11));
    }
}

// Shared with mac/lid.swift. Bit 7 allows battery use, codes 3 and 4
// represent whole hours because 180 and 240 exceed the remaining 7 bits.
fn timer_command(minutes: Option<&str>, mode: Option<&str>) -> Option<u8> {
    let duration = match minutes? {
        "15" => 15,
        "30" => 30,
        "60" => 60,
        "120" => 120,
        "180" => 3,
        "240" => 4,
        _ => return None,
    };
    match mode? {
        "battery" if duration != 4 => Some(duration | 128),
        "ac" => Some(duration),
        _ => None,
    }
}

pub(super) async fn change(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let fields = match checked_mac(&s, &headers, &body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let get = |k: &str| fields.get(k).map(String::as_str);
    let done = || Redirect::to("/ui/mac#lid").into_response();
    if get("action") == Some("off") {
        let (reply, confirmation) = oneshot::channel();
        {
            let mut lid = s.mac.lid.lock().unwrap();
            let Some(sender) = lid.stop.take() else { return done() };
            // Keep the slot occupied until the supervisor confirms release.
            lid.restoring = true;
            lid.status = "Restoring normal sleep…".into();
            let _ = sender.send(reply);
        }
        return if matches!(timeout(WAIT * 3, confirmation).await, Ok(Ok(true))) {
            done()
        } else {
            stop_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Check sleep status",
                "Open the lid and refresh My Mac. Restoration has not been confirmed.",
            )
        };
    }
    if get("action") != Some("on") || get("ready") != Some("yes") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if get("mode") == Some("battery") && get("minutes") == Some("240") {
        return stop_page(
            StatusCode::BAD_REQUEST,
            "Four hours requires plugged-in mode",
            "Choose Plugged in only or select up to three hours with battery power.",
        );
    }
    let Some(command) = timer_command(get("minutes"), get("mode")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let number = |key| get(key).and_then(|s| s.parse::<u8>().ok());
    let (Some(floor @ 10..=95), Some(ceiling @ 60..=70)) = (number("floor"), number("ceiling")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (started, confirmation) = oneshot::channel();
    {
        let mut awake = s.mac.awake.lock().unwrap();
        let mut lid = s.mac.lid.lock().unwrap();
        if super::power::active(&mut awake).is_some() || lid.busy() {
            return stop_page(
                StatusCode::CONFLICT,
                "Power mode already active",
                "Turn off the current power mode first.",
            );
        }
        if !std::path::Path::new(SOCKET).exists() {
            return stop_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Install the Mac helper",
                "Run make lid-install on your Mac.",
            );
        }
        let (sender, stop) = oneshot::channel();
        lid.stop = Some(sender);
        lid.status = "Starting… Keep the lid open until On appears.".into();
        tokio::spawn(supervise(
            s.mac.lid.clone(),
            stop,
            [2, command, floor, ceiling],
            started,
            SOCKET,
        ));
    }
    let _ = timeout(WAIT * 2, confirmation).await;
    done()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_limits_depend_on_power_mode() {
        assert_eq!(timer_command(Some("180"), Some("battery")), Some(131));
        assert_eq!(timer_command(Some("180"), Some("ac")), Some(3));
        assert_eq!(timer_command(Some("240"), Some("ac")), Some(4));
        assert_eq!(timer_command(Some("240"), Some("battery")), None);
        assert_eq!(timer_command(Some("241"), Some("ac")), None);
        assert_eq!(timer_command(Some("181"), Some("battery")), None);
    }

    #[tokio::test]
    async fn helper_reports_safety_stop_or_confirms_manual_release() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lid.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        for reason in [2, 6, 10] {
            let (sender, stop) = oneshot::channel();
            let state = Arc::new(Mutex::new(Lid {
                stop: Some(sender),
                ..Default::default()
            }));
            let (started, ready) = oneshot::channel();
            let session = supervise(state.clone(), stop, [2, 143, 20, 65], started, path.to_str().unwrap());
            let helper = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 4];
                stream.read_exact(&mut request).await.unwrap();
                assert_eq!(request, [2, 143, 20, 65]);
                stream.write_u8(1).await.unwrap();
                ready.await.unwrap();
                assert!(
                    state
                        .lock()
                        .unwrap()
                        .status
                        .contains("Battery allowed · 20% battery · 65 °C")
                );
                if reason == 6 {
                    stream.write_u8(reason).await.unwrap();
                } else {
                    let (ack, response) = oneshot::channel();
                    state.lock().unwrap().stop.take().unwrap().send(ack).unwrap();
                    assert_eq!(stream.read_u8().await.unwrap(), 0);
                    stream.write_u8(reason).await.unwrap();
                    assert_eq!(response.await.unwrap(), reason == 2);
                }
            };
            tokio::join!(session, helper);
            let lid = state.lock().unwrap();
            assert!(!lid.busy());
            assert_eq!(lid.status, message(reason));
        }
    }
}
