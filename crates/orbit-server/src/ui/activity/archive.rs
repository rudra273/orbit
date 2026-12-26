//! Opt-in local host metrics only. Never persist process identifiers, labels or turns.
use super::*;
use std::fs;

#[derive(Deserialize, Serialize)]
struct Archive {
    alerts: bool,
    samples: Vec<Point>,
}

fn path(s: &AppState) -> Result<PathBuf> {
    Ok(s.agents
        .preferences_file()
        .context("No local settings")?
        .with_extension("history.json"))
}

fn write(path: &std::path::Path, h: &History) -> Result<()> {
    let dir = path.parent().context("No directory")?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let samples = h
        .samples
        .iter()
        .filter(|p| (0..86400).contains(&(now() - p.at)))
        .map(|p| Point {
            exceeded: BTreeSet::new(),
            turns: vec![],
            top: HashMap::new(),
            ..*p
        })
        .collect();
    serde_json::to_writer(
        &mut tmp,
        &Archive {
            alerts: h.alerts,
            samples,
        },
    )?;
    tmp.persist(path)?;
    Ok(())
}

fn read(path: &std::path::Path) -> Result<Archive> {
    let f = fs::File::open(path)?;
    ensure!(f.metadata()?.len() < 256 * 1024);
    let mut data: Archive = serde_json::from_reader(f)?;
    ensure!(data.samples.len() <= 288 && data.samples.windows(2).all(|p| p[0].at < p[1].at));
    data.samples.retain(|p| (0..86400).contains(&(now() - p.at)));
    for sample in &mut data.samples {
        sample.turns.clear();
    }
    Ok(data)
}

pub(super) fn disable(s: &AppState, h: &mut History) -> Result<()> {
    if h.persistent || h.archive_error {
        let file = path(s)?;
        if file.try_exists()? {
            fs::remove_file(file)?;
        }
        h.persistent = false;
        h.archive_error = false;
    }
    Ok(())
}

pub(super) fn enable(s: &AppState, h: &mut History) -> Result<()> {
    ensure!(h.enabled);
    write(&path(s)?, h)?;
    h.persistent = true;
    h.archive_error = false;
    Ok(())
}

pub(super) fn update(s: &AppState, h: &mut History) {
    if h.persistent {
        h.archive_error = path(s).and_then(|file| write(&file, h)).is_err();
    }
}

pub(super) fn restore(s: &Arc<AppState>) {
    let Ok(file) = path(s) else { return };
    if matches!(file.try_exists(), Ok(false)) {
        return;
    }
    let mut h = s.mac.monitor.state.lock().unwrap();
    let Ok(data) = read(&file) else {
        h.archive_error = true;
        return;
    };
    h.samples = data.samples.into();
    h.alerts = data.alerts;
    h.enabled = true;
    h.persistent = true;
    h.epoch += 1;
    let epoch = h.epoch;
    drop(h);
    schedule(s, epoch);
    let s = s.clone();
    tokio::spawn(async move {
        scheduled_sample(&s, epoch).await;
    });
}

#[test]
fn disk_history_excludes_identifiers_and_expired_samples() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("history");
    let mut h = History::default();
    let id = Uuid::new_v4();
    for at in [now() - 90000, now()] {
        let mut p = Snapshot {
            at,
            used: Some(120),
            ..Default::default()
        }
        .point();
        p.turns.push((id, 100, 1.0));
        p.top.insert((42, "private".into()), (100, 1.0, Some(id)));
        h.samples.push_back(p);
    }
    write(&file, &h).unwrap();
    let raw = fs::read_to_string(&file).unwrap();
    assert!(!raw.contains("private") && !raw.contains(&id.to_string()));
    let data = read(&file).unwrap();
    assert_eq!(data.samples.len(), 1);
    assert_eq!(data.samples[0].used, Some(120));
    assert!(data.samples[0].turns.is_empty());
}
