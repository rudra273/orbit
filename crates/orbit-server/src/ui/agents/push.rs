//! Opt-in Web Push. Never put prompt text, paths, or approval details in a push.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use p256::{SecretKey, elliptic_curve::rand_core::OsRng};
use std::time::Duration;
use web_push::{ContentEncoding, SubscriptionInfo, Urgency, VapidSignatureBuilder, WebPushMessageBuilder};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Device {
    sub: SubscriptionInfo,
    origin: String,
}

#[derive(Serialize, Deserialize)]
struct Store {
    private: String,
    devices: Vec<Device>,
}

impl Store {
    fn load(path: &PathBuf) -> Result<Self> {
        if path.try_exists()? {
            return Ok(serde_json::from_reader(std::fs::File::open(path)?)?);
        }
        Ok(Self {
            private: B64.encode(SecretKey::random(&mut OsRng).to_bytes()),
            devices: vec![],
        })
    }
}

#[derive(Clone, Serialize)]
pub(super) struct Alert {
    kind: &'static str,
    chat: Option<Uuid>,
    provider: Option<Provider>,
    run: Uuid,
    #[serde(skip)]
    pending: Option<std::sync::Weak<()>>,
}

impl Alert {
    pub(super) fn new(chat: &Chat, kind: &'static str) -> Self {
        Self {
            kind,
            chat: Some(chat.id),
            provider: Some(chat.provider),
            run: chat.run,
            pending: None,
        }
    }
    pub(super) fn approval(chat: &Chat, approval: &Approval) -> Self {
        Self {
            pending: Some(Arc::downgrade(&approval.lifetime)),
            ..Self::new(chat, "approval")
        }
    }
    pub(super) fn budget() -> Self {
        Self {
            kind: "budget",
            ..Self::test()
        }
    }
    pub(super) fn pressure() -> Self {
        Self {
            kind: "pressure",
            ..Self::test()
        }
    }
    fn test() -> Self {
        Self {
            kind: "test",
            chat: None,
            provider: None,
            run: Uuid::new_v4(),
            pending: None,
        }
    }
}

fn validate(sub: &SubscriptionInfo) -> Result<()> {
    let url = reqwest::Url::parse(&sub.endpoint)?;
    ensure!(
        sub.endpoint.len() <= 4096
            && sub.endpoint == url.as_str()
            && url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.path().len() > 1
            && matches!(
                url.host_str(),
                Some("web.push.apple.com" | "fcm.googleapis.com" | "updates.push.services.mozilla.com")
            ),
        "Unsupported push service"
    );
    ensure!(B64.decode(&sub.keys.auth)?.len() == 16, "Invalid auth secret");
    let key = B64.decode(&sub.keys.p256dh)?;
    ensure!(
        key.len() == 65 && p256::PublicKey::from_sec1_bytes(&key).is_ok(),
        "Invalid subscription key"
    );
    Ok(())
}

pub(super) struct Push {
    path: PathBuf,
    store: Mutex<Store>,
    public: String,
    client: reqwest::Client,
    tx: mpsc::Sender<Alert>,
}

impl Push {
    pub(super) fn start(path: PathBuf) -> Result<Arc<Self>> {
        let store = Store::load(&path)?;
        let public = B64.encode(VapidSignatureBuilder::from_base64_no_sub(&store.private)?.get_public_key());
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()?;
        let (tx, mut rx) = mpsc::channel(128);
        let push = Arc::new(Self {
            path,
            store: Mutex::new(store),
            public,
            client,
            tx,
        });
        let weak = Arc::downgrade(&push);
        // Preserve turn order and bound work even if the push service is offline.
        tokio::spawn(async move {
            while let Some(alert) = rx.recv().await {
                let Some(push) = weak.upgrade() else { break };
                let mut sends = tokio::task::JoinSet::new();
                let devices = push.store.lock().unwrap().devices.clone();
                for device in devices {
                    let push = push.clone();
                    let alert = alert.clone();
                    sends.spawn(async move { push.send(&device, &alert).await });
                }
                while let Some(result) = sends.join_next().await {
                    if !matches!(result, Ok(Ok(()))) {
                        tracing::warn!("Agent push delivery failed");
                    }
                }
            }
        });
        Ok(push)
    }

    pub(super) fn notify(&self, alert: Alert) {
        if !self.store.lock().unwrap().devices.is_empty() && self.tx.try_send(alert).is_err() {
            tracing::warn!("Agent notification queue unavailable");
        }
    }

    fn change(&self, device: &Device, enable: bool) -> Result<()> {
        let mut store = self.store.lock().unwrap();
        let mut devices = store.devices.clone();
        devices.retain(|d| {
            if enable {
                d.sub.endpoint != device.sub.endpoint
            } else {
                d != device
            }
        });
        if enable {
            ensure!(devices.len() < 12, "Device limit reached");
            devices.push(device.clone());
        }
        if devices == store.devices {
            return Ok(());
        }
        let next = Store {
            private: store.private.clone(),
            devices,
        };
        let dir = self.path.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &next)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        *store = next;
        Ok(())
    }

    fn request(&self, device: &Device, alert: &Alert) -> Result<reqwest::Request> {
        let sub = &device.sub;
        validate(sub)?;
        let mut signature = VapidSignatureBuilder::from_base64(&self.store.lock().unwrap().private, sub)?;
        signature.add_claim("sub", device.origin.clone());
        let data = serde_json::to_vec(alert)?;
        let mut msg = WebPushMessageBuilder::new(sub);
        msg.set_ttl(if alert.kind == "approval" { 300 } else { 3600 });
        msg.set_topic(alert.run.simple().to_string());
        msg.set_urgency(Urgency::High);
        msg.set_vapid_signature(signature.build()?);
        msg.set_payload(ContentEncoding::Aes128Gcm, &data);
        let (parts, body) = web_push::request_builder::build_request::<reqwest::Body>(msg.build()?).into_parts();
        let mut request = self.client.post(&sub.endpoint).body(body);
        for (k, v) in &parts.headers {
            request = request.header(k.as_str(), v.as_bytes());
        }
        Ok(request.build()?)
    }

    async fn send(&self, device: &Device, alert: &Alert) -> Result<()> {
        for delay in [0, 1, 4] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
            // A decision, cancellation or completed turn invalidates queued approval retries.
            if alert.pending.as_ref().is_some_and(|p| p.upgrade().is_none()) {
                return Ok(());
            }
            ensure!(self.store.lock().unwrap().devices.contains(device), "Disabled");
            let Ok(response) = self.client.execute(self.request(device, alert)?).await else {
                continue;
            };
            let status = response.status();
            if status.is_success() {
                return Ok(());
            }
            if matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE) {
                self.change(device, false)?;
            }
            if !status.is_server_error() {
                break;
            }
        }
        anyhow::bail!("Delivery failed")
    }
}

pub(super) async fn handle(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let Some(push) = &s.agents.push else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let action = fields.get("action").map(String::as_str);
    let result = async {
        let mut enabled = false;
        if action != Some("key") {
            let sub: SubscriptionInfo =
                serde_json::from_str(fields.get("subscription").context("Missing subscription")?)?;
            validate(&sub)?;
            let origin = headers
                .get(header::ORIGIN)
                .context("Missing origin")?
                .to_str()?
                .to_owned();
            let url = reqwest::Url::parse(&origin)?;
            ensure!(
                url.scheme() == "https" && url.origin().ascii_serialization() == origin,
                "Use HTTPS"
            );
            let device = Device { sub, origin };
            match action {
                Some("enable") => push.change(&device, true)?,
                Some("disable") => push.change(&device, false)?,
                Some("test") => push.send(&device, &Alert::test()).await?,
                Some("status") => (),
                _ => anyhow::bail!("Invalid action"),
            }
            enabled = push.store.lock().unwrap().devices.contains(&device);
        }
        Ok::<_, anyhow::Error>(json!({"key":push.public,"enabled":enabled}))
    }
    .await;
    match result {
        Ok(data) => ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscriptions_persist_and_web_push_is_encrypted_and_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push.json");
        let service = Push::start(path.clone()).unwrap();
        let (key, auth) = ece::generate_keypair_and_auth_secret().unwrap();
        let mut device = Device {
            origin: "https://orbit.example.org".into(),
            sub: SubscriptionInfo::new(
                "https://web.push.apple.com/test".to_owned(),
                B64.encode(key.pub_as_raw().unwrap()),
                B64.encode(auth),
            ),
        };
        service.change(&device, true).unwrap();
        service.change(&device, true).unwrap();
        let restored = Push::start(path).unwrap();
        assert_eq!(restored.public, service.public);
        assert_eq!(B64.decode(&restored.public).unwrap().len(), 65);
        assert_eq!(restored.store.lock().unwrap().devices.len(), 1);
        let chat = Chat {
            view_only: false,
            id: Uuid::new_v4(),
            run: Uuid::new_v4(),
            provider: Provider::Codex,
            thread: None,
            updated: 0,
            edit: true,
            project: "/private".into(),
            title: "secret".into(),
            events: vec![],
            status: "Running".into(),
        };
        let alert = Alert::new(&chat, "completed");
        let request = restored.request(&device, &alert).unwrap();
        assert_eq!(request.headers()["content-encoding"], "aes128gcm");
        assert!(
            request.headers()["authorization"]
                .to_str()
                .unwrap()
                .starts_with("vapid ")
        );
        let bytes = request.body().unwrap().as_bytes().unwrap();
        let data = ece::decrypt(&key.raw_components().unwrap(), &auth, bytes).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&data).unwrap(),
            json!({"chat":chat.id,"run":chat.run,"provider":"codex","kind":"completed"})
        );
        restored.change(&device, false).unwrap();
        assert!(restored.store.lock().unwrap().devices.is_empty());
        for endpoint in [
            "http://web.push.apple.com/a",
            "https://127.0.0.1/",
            "https://web.push.apple.com.invalid/a",
            "https://fcm.googleapis.com:8080/a",
        ] {
            device.sub.endpoint = endpoint.into();
            assert!(validate(&device.sub).is_err());
        }
    }

    #[tokio::test]
    async fn alerts_follow_task_transitions_without_duplicates_or_stale_retries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push.json");
        let mut service = Push::start(path).unwrap();
        // Capture the queue without delivering anything to a real push service.
        let (tx, mut rx) = mpsc::channel(8);
        let mut inner = Arc::into_inner(service).unwrap();
        inner.tx = tx;
        inner.store.get_mut().unwrap().devices.push(Device {
            sub: SubscriptionInfo::default(),
            origin: String::new(),
        });
        service = Arc::new(inner);
        let agents = Agents {
            push: Some(service),
            file: Some(dir.path().join("history.json")),
            ..Default::default()
        };
        agents
            .state
            .lock()
            .unwrap()
            .projects
            .push(Project::new(dir.path().canonicalize().unwrap()));
        let mut fields = crate::ui::form(b"prompt=Test");
        fields.insert(
            "project".into(),
            dir.path().canonicalize().unwrap().display().to_string(),
        );
        let (chat, _, _) = agents.launch(&fields).unwrap();
        agents.update(chat.run, |_, pending| {
            pending.push(Approval {
                lifetime: Default::default(),
                id: Uuid::new_v4(),
                kind: "Command".into(),
                details: "private".into(),
                request: json!({}),
            })
        });
        agents.update(chat.run, |chat, _| chat.add("Progress", "checkpoint", None));
        agents.checkpoint();
        let approval = rx.try_recv().unwrap();
        assert_eq!(approval.kind, "approval");
        assert!(approval.pending.as_ref().unwrap().upgrade().is_some());
        let restored = Agents {
            file: agents.file.clone(),
            ..Default::default()
        };
        restored.state.lock().unwrap().chats =
            serde_json::from_reader(std::fs::File::open(restored.file.as_ref().unwrap()).unwrap()).unwrap();
        restored.recover();
        restored.recover();
        let state = restored.state.lock().unwrap();
        assert_eq!(state.chats[0].status, "Interrupted");
        assert_eq!(state.chats[0].events.iter().filter(|e| e.kind == "Error").count(), 1);
        assert!(state.chats[0].events.iter().any(|e| e.text == "checkpoint"));
        assert!(state.active.is_empty());
        agents.finish(chat.run, "Completed", None);
        agents.finish(chat.run, "Completed", None);
        assert!(approval.pending.unwrap().upgrade().is_none());
        assert_eq!(rx.try_recv().unwrap().kind, "completed");
        assert!(rx.try_recv().is_err());
    }
}
