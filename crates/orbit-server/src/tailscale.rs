//! On-demand Tailscale HTTPS mobile access managed directly by `orbit-server`.
//!
//! Spawns `tailscale serve --https=<port> http://127.0.0.1:<port>` as a supervised child
//! process (`kill_on_drop(true)`), mirroring `mac/mobile.py` without requiring a separate
//! terminal session.
//!
//! Turning mobile access on is remembered, so [`MobileAccess::keep`] brings it back after a restart
//! or a Tailscale outage until the owner turns it off.

use serde_json::Value;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::timeout,
};

const MACOS_TAILSCALE_APP: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
const CMD_TIMEOUT: Duration = Duration::from_secs(6);
const READY_TIMEOUT: Duration = Duration::from_secs(14);
const CHECK_EVERY: Duration = Duration::from_secs(20);

struct ActiveTunnel {
    origin: String,
    child: Child,
}

#[derive(Default)]
pub struct MobileAccess {
    listener: Mutex<Option<SocketAddr>>,
    tunnel: Mutex<Option<ActiveTunnel>>,
    busy: tokio::sync::Mutex<()>,
    memory: Mutex<Memory>,
}

/// The owner's saved choice.
#[derive(Default)]
struct Memory {
    file: Option<PathBuf>,
    /// This Mac's tailnet host while mobile access is meant to be on.
    host: Option<String>,
    /// Why it is not up yet.
    problem: Option<String>,
}

/// Snapshot of Tailscale mobile access state for rendering in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Running locally without Tailscale HTTPS.
    Off,
    /// Managed live by `orbit-server` (started from the UI).
    Managed(String),
    /// Turned on, but not reachable at the moment. Orbit keeps trying.
    Waiting(String),
    /// Configured externally at startup (e.g. `make mobile` or `ORBIT_PUBLIC_URL=https://...`).
    External(String),
}

impl MobileAccess {
    /// Records the server's loopback listener address so the UI can manage `tailscale serve`.
    pub fn configure_loopback(&self, addr: SocketAddr) {
        if addr.ip().is_loopback() {
            *self.listener.lock().unwrap() = Some(addr);
        }
    }

    pub fn loopback_addr(&self) -> Option<SocketAddr> {
        *self.listener.lock().unwrap()
    }

    /// Returns the managed Tailscale HTTPS origin if the child process is still running.
    pub fn active_origin(&self) -> Option<String> {
        let mut slot = self.tunnel.lock().unwrap();
        if let Some(active) = slot.as_mut()
            && matches!(active.child.try_wait(), Ok(Some(_)))
        {
            *slot = None;
        }
        slot.as_ref().map(|a| a.origin.clone())
    }

    pub fn status(&self, configured_issuer: &str) -> Status {
        if let Some(origin) = self.active_origin() {
            Status::Managed(origin)
        } else if configured_issuer.starts_with("https://") {
            Status::External(configured_issuer.to_string())
        } else {
            let memory = self.memory.lock().unwrap();
            match memory.host {
                Some(_) => Status::Waiting(
                    memory
                        .problem
                        .clone()
                        .unwrap_or_else(|| "Connecting to Tailscale.".into()),
                ),
                None => Status::Off,
            }
        }
    }

    /// Load the saved choice. Returns the tailnet host when mobile access was left on.
    pub fn configure(&self, file: PathBuf) -> Option<String> {
        let host = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|saved| saved["host"].as_str().map(str::to_owned))
            .filter(|host| is_valid_ts_host(host));
        let mut memory = self.memory.lock().unwrap();
        memory.file = Some(file);
        memory.host = host.clone();
        host
    }

    fn remember(&self, origin: &str) -> std::io::Result<()> {
        let host = origin.trim_start_matches("https://");
        let host = host.split(':').next().unwrap_or(host).to_owned();
        let mut memory = self.memory.lock().unwrap();
        if let Some(file) = &memory.file {
            let dir = file.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut temp, &serde_json::json!({ "host": host }))?;
            temp.persist(file)?;
        }
        memory.host = Some(host);
        memory.problem = None;
        Ok(())
    }

    fn forget(&self) -> std::io::Result<()> {
        let mut memory = self.memory.lock().unwrap();
        memory.host = None;
        memory.problem = None;
        match memory.file.as_ref().map(std::fs::remove_file) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Turn mobile access on until [`Self::disable`].
    pub async fn enable(&self) -> Result<String, String> {
        let _guard = self.busy.lock().await;
        let origin = self.start().await?;
        self.remember(&origin)
            .map_err(|e| format!("Mobile access is on, but it will not come back after a restart: {e}"))?;
        Ok(origin)
    }

    /// Turn mobile access off, and keep it off.
    pub async fn disable(&self) -> Result<(), String> {
        // Forget first: a restore that is waiting for `busy` checks again once it has it.
        let forgotten = self.forget();
        self.stop().await;
        forgotten.map_err(|e| format!("Mobile access is off, but it may come back after a restart: {e}"))
    }

    /// Bring the tunnel up if the owner left it on and it is down.
    async fn restore(&self) {
        let _guard = self.busy.lock().await;
        if self.memory.lock().unwrap().host.is_none() || self.active_origin().is_some() {
            return;
        }
        let problem = self.start().await.err();
        let mut memory = self.memory.lock().unwrap();
        if let Some(problem) = &problem
            && memory.problem.as_ref() != Some(problem)
        {
            tracing::warn!(%problem, "Mobile access is not up yet");
        }
        memory.problem = problem;
    }

    /// Keep the owner's choice in effect. Tailscale can connect long after Orbit starts.
    pub async fn keep(&self) {
        loop {
            self.restore().await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    }

    /// Starts `tailscale serve --https=<port> http://127.0.0.1:<port>` and waits for `/healthz`.
    /// The caller holds `busy`.
    async fn start(&self) -> Result<String, String> {
        if let Some(origin) = self.active_origin() {
            return Ok(origin);
        }
        let addr = self
            .loopback_addr()
            .ok_or_else(|| "Tailscale mobile access requires Orbit to listen on loopback (127.0.0.1).".to_string())?;
        let port = addr.port();
        let local = format!("http://127.0.0.1:{port}");
        let cli = find_tailscale().ok_or_else(|| {
            "Tailscale is not installed. Install Tailscale from https://tailscale.com/download and sign in to your tailnet."
                .to_string()
        })?;

        let status = read_json(&cli, &["status", "--json"]).await?;
        if status.get("BackendState").and_then(Value::as_str) != Some("Running") {
            return Err("Tailscale is not connected. Open Tailscale on your Mac and connect first.".into());
        }
        let host = status
            .pointer("/Self/DNSName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_end_matches('.');
        if !is_valid_ts_host(host) {
            return Err("Enable MagicDNS for your tailnet in Tailscale settings and reconnect your Mac.".into());
        }
        let origin = format!("https://{host}:{port}");

        let serve_status = read_json(&cli, &["serve", "status", "--json"]).await?;
        if port_occupied(&serve_status, port) {
            return Err(format!(
                "Tailscale port {port} already has a serve handler. Check `tailscale serve status` before starting mobile access."
            ));
        }

        let mut child = Command::new(&cli)
            .args(["serve", &format!("--https={port}"), &local])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("Could not launch Tailscale Serve: {e}"))?;

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| format!("Could not initialize health probe: {e}"))?;
        let health_url = format!("{origin}/healthz");
        let deadline = Instant::now() + READY_TIMEOUT;
        let mut ready = false;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            if let Ok(resp) = client.get(&health_url).send().await
                && resp.status().is_success()
                && resp.text().await.is_ok_and(|body| body == "ok")
            {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        if !ready {
            let _ = child.start_kill();
            let mut err_buf = Vec::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = timeout(Duration::from_secs(1), stderr.read_to_end(&mut err_buf)).await;
            }
            let _ = timeout(Duration::from_secs(2), child.wait()).await;
            let detail = String::from_utf8_lossy(&err_buf).trim().to_string();
            if detail.contains("enable HTTPS") || detail.contains("login.tailscale.com") {
                return Err(
                    "Tailscale HTTPS certificates are not enabled yet on this tailnet. Enable HTTPS in the Tailscale admin console (DNS → HTTPS Certificates), then try again."
                        .into(),
                );
            }
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                let short: String = detail.chars().take(200).collect();
                format!(" ({short})")
            };
            return Err(format!(
                "Timed out waiting for Tailscale HTTPS at {origin}. Ensure Tailscale HTTPS is enabled on your tailnet.{suffix}"
            ));
        }

        tracing::info!(origin = %origin, "Tailscale mobile access enabled");
        *self.tunnel.lock().unwrap() = Some(ActiveTunnel {
            origin: origin.clone(),
            child,
        });
        Ok(origin)
    }

    /// Cleanly terminates the managed `tailscale serve` child process. The saved choice stays.
    pub async fn stop(&self) {
        let _guard = self.busy.lock().await;
        let active = self.tunnel.lock().unwrap().take();
        if let Some(mut tunnel) = active {
            let _ = tunnel.child.start_kill();
            let _ = timeout(Duration::from_secs(4), tunnel.child.wait()).await;
            tracing::info!(origin = %tunnel.origin, "Tailscale mobile access stopped");
        }
    }
}

/// Best-effort startup lookup of this Mac's verified Tailscale MagicDNS hostname so MCP
/// DNS-rebinding protection accepts it once mobile access is toggled on in the UI.
pub async fn detect_tailnet_host() -> Option<String> {
    let cli = find_tailscale()?;
    let output = timeout(
        Duration::from_secs(2),
        Command::new(&cli)
            .args(["status", "--json"])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let json: Value = serde_json::from_slice(&output.stdout).ok()?;
    let host = json
        .pointer("/Self/DNSName")
        .and_then(Value::as_str)?
        .trim_end_matches('.');
    is_valid_ts_host(host).then(|| host.to_string())
}

fn find_tailscale() -> Option<PathBuf> {
    let app = Path::new(MACOS_TAILSCALE_APP);
    if app.is_file() {
        return Some(app.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("tailscale");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

async fn read_json(cli: &Path, args: &[&str]) -> Result<Value, String> {
    let output = timeout(CMD_TIMEOUT, Command::new(cli).args(args).stdin(Stdio::null()).output())
        .await
        .map_err(|_| "Timed out reading Tailscale status. Open Tailscale and connect.".to_string())?
        .map_err(|e| format!("Could not run Tailscale CLI: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "Could not read Tailscale status. Open Tailscale and connect. {stderr}"
        ));
    }
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("Unexpected Tailscale JSON output: {e}"))
}

fn is_valid_ts_host(host: &str) -> bool {
    let Some(prefix) = host.strip_suffix(".ts.net") else {
        return false;
    };
    !prefix.is_empty()
        && prefix
            .split('.')
            .all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn port_occupied(status: &Value, port: u16) -> bool {
    let port_str = port.to_string();
    let suffix = format!(":{port}");
    let mut configs: Vec<&Value> = vec![status];
    if let Some(fg) = status.get("Foreground").and_then(Value::as_object) {
        configs.extend(fg.values());
    }
    configs.into_iter().any(|cfg| {
        cfg.get("TCP")
            .and_then(Value::as_object)
            .is_some_and(|tcp| tcp.contains_key(&port_str))
            || cfg
                .get("Web")
                .and_then(Value::as_object)
                .is_some_and(|web| web.keys().any(|k| k.ends_with(&suffix)))
            || cfg.get("AllowFunnel").and_then(Value::as_object).is_some_and(|funnel| {
                funnel
                    .iter()
                    .any(|(k, v)| k.ends_with(&suffix) && v.as_bool() == Some(true))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_magicdns_hostnames_strictly() {
        assert!(is_valid_ts_host("mac.tail1234.ts.net"));
        assert!(is_valid_ts_host("my-mac-01.ts.net"));
        assert!(!is_valid_ts_host(".ts.net"));
        assert!(!is_valid_ts_host("ts.net"));
        assert!(!is_valid_ts_host("evil.example.com"));
        assert!(!is_valid_ts_host("bad..tail.ts.net"));
        assert!(!is_valid_ts_host("bad host.ts.net"));
        assert!(!is_valid_ts_host("mac.ts.net:8787"));
    }

    #[tokio::test]
    async fn the_choice_survives_a_restart_until_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mobile.json");
        let first = MobileAccess::default();
        assert_eq!(first.configure(file.clone()), None);
        assert_eq!(first.status("http://127.0.0.1:8787"), Status::Off);
        // A failed attempt is not remembered. There is no loopback listener here.
        assert!(first.enable().await.is_err());
        assert!(!file.exists());
        first.remember("https://mac.tail1.ts.net:8787").unwrap();
        // Stopping for a restart keeps the choice.
        first.stop().await;

        let next = MobileAccess::default();
        assert_eq!(next.configure(file.clone()).as_deref(), Some("mac.tail1.ts.net"));
        next.restore().await;
        let Status::Waiting(problem) = next.status("http://127.0.0.1:8787") else {
            panic!("the choice was lost");
        };
        assert!(problem.contains("loopback"));
        next.disable().await.unwrap();
        next.restore().await;
        assert_eq!(next.status("http://127.0.0.1:8787"), Status::Off);
        assert_eq!(MobileAccess::default().configure(file.clone()), None);

        std::fs::write(&file, r#"{"host":"evil.example.com"}"#).unwrap();
        assert_eq!(MobileAccess::default().configure(file), None);
    }

    #[test]
    fn detects_occupied_serve_ports_in_background_and_foreground() {
        assert!(!port_occupied(&json!({}), 8787));
        assert!(port_occupied(&json!({"TCP": {"8787": {}}}), 8787));
        assert!(port_occupied(&json!({"Web": {"mac.ts.net:8787": {}}}), 8787));
        assert!(port_occupied(
            &json!({"Foreground": {"abc": {"Web": {"mac.ts.net:8787": {}}}}}),
            8787
        ));
        assert!(port_occupied(&json!({"AllowFunnel": {"mac.ts.net:8787": true}}), 8787));
        assert!(!port_occupied(
            &json!({"AllowFunnel": {"mac.ts.net:8787": false}, "TCP": {"443": {}}}),
            8787
        ));
    }
}
