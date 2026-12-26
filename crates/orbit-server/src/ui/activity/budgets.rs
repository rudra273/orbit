//! Advisory RSS thresholds. Disabled by default. Never terminate a process here.
use super::*;

#[derive(Serialize)]
pub(super) struct Budget {
    project: String,
    rss: u64,
    limit: u64,
}

impl Snapshot {
    pub(super) fn budgets(&mut self, limits: Vec<(String, u64)>) {
        self.budgets = limits
            .into_iter()
            .map(|(project, mib)| {
                let rss = self
                    .jobs
                    .iter()
                    .filter(|j| j.project.as_ref() == Some(&project))
                    .fold(0u64, |sum, j| sum.saturating_add(j.rss));
                Budget {
                    project,
                    rss,
                    limit: mib << 20,
                }
            })
            .collect();
    }
    pub(super) fn exceeded(&self) -> BTreeSet<String> {
        self.budgets
            .iter()
            .filter(|b| b.rss > b.limit)
            .map(|b| b.project.clone())
            .collect()
    }
}

impl History {
    pub(super) fn budget_alert(&mut self, p: &Point) -> bool {
        let Some(prev) = self
            .samples
            .back()
            .filter(|last| (150..=450).contains(&(p.at - last.at)))
        else {
            self.over_budget.clear();
            return false;
        };
        self.over_budget
            .retain(|key| prev.exceeded.contains(key) || p.exceeded.contains(key));
        let mut notify = false;
        for name in prev.exceeded.intersection(&p.exceeded) {
            notify |= self.over_budget.insert(name.clone());
        }
        notify && self.alerts
    }

    pub(super) fn growing(&self, job: &Job, at: i64) -> bool {
        let mut time = at;
        let mut rss = job.rss;
        let key = job.key();
        if self.samples.len() < 3 {
            return false;
        }
        for p in self.samples.iter().rev().take(3) {
            let Some(&(prior, _, _)) = p.top.get(&key) else {
                return false;
            };
            if !(150..=450).contains(&(time - p.at)) || rss <= prior {
                return false;
            }
            time = p.at;
            rss = prior;
        }
        job.rss - rss >= 256 * 1024 * 1024
    }
}

#[test]
fn sustained_growth_and_budgets_require_contiguous_samples() {
    let mut h = History {
        alerts: true,
        ..Default::default()
    };
    let mut snap = Snapshot {
        jobs: vec![Job {
            pid: 5,
            project: Some("A".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    for i in 1..=4 {
        snap.at = i * 300;
        snap.jobs[0].rss = (i as u64 * 100) << 20;
        snap.budgets(vec![("A".into(), 80)]);
        assert_eq!(h.growing(&snap.jobs[0], snap.at), i == 4);
        let point = snap.point();
        assert_eq!(h.budget_alert(&point), i == 2);
        h.record(point);
    }
    snap.jobs[0].start = "reused".into();
    assert!(!h.growing(&snap.jobs[0], 1500));
    snap.at = 4000;
    assert!(!h.budget_alert(&snap.point()));
}
