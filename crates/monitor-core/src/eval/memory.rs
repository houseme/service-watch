//! Read-only RSS diagnostics. No probe results or recovery actions originate here.
use super::{
    CollectOutput, JournalEvent, MAX_TICK, ProcessIdentity, TargetStatus, find_by_identity,
};
use crate::config::CollectCfg;
use crate::model::control::{ExitSample, MemoryEvidence, MemoryStatus};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const WINDOW: usize = 12;

#[derive(Default)]
struct History {
    samples: VecDeque<(Instant, ExitSample)>,
    peak: u64,
    private_peak: Option<u64>,
    last_high: Option<u64>,
}

impl History {
    fn observe(&mut self, rss: u64, limit: Option<u64>) -> Option<&'static str> {
        self.peak = self.peak.max(rss);
        let limit = limit?;
        match self.last_high {
            None if rss > limit => {
                self.last_high = Some(rss);
                Some("high")
            }
            Some(_) if rss <= limit - limit.div_ceil(10) => {
                self.last_high = None;
                Some("recovered")
            }
            Some(last) if rss.saturating_sub(last) >= last.div_ceil(4) => {
                self.last_high = Some(rss);
                Some("growth")
            }
            _ => None,
        }
    }
}

pub(super) struct Tracker {
    config: CollectCfg,
    // A wrapper and its child have independent lifetimes and counters.
    histories: HashMap<String, HashMap<(ProcessIdentity, ProcessIdentity), History>>,
}

impl Tracker {
    pub(super) fn new(config: &CollectCfg) -> Self {
        Self {
            config: config.clone(),
            histories: HashMap::new(),
        }
    }

    pub(super) fn update(
        &mut self,
        snap: &CollectOutput,
        now: Instant,
        targets: &mut [TargetStatus],
        mut emit: impl FnMut(JournalEvent),
    ) {
        if now.saturating_duration_since(snap.collected_at)
            > self.config.interval.saturating_mul(2).max(MAX_TICK)
            || snap.hardware.host.is_none()
        {
            return;
        }
        let mut previous = std::mem::take(&mut self.histories);
        for target in targets {
            let Some(expected) = target.identity.filter(|id| id.start_time > 0) else {
                continue;
            };
            let Some(root) = find_by_identity(snap, &expected) else {
                continue;
            };
            let limit = self
                .config
                .memory_threshold_mib
                .get(&target.name)
                .and_then(|v| v.checked_mul(1024 * 1024));
            let mut histories = previous.remove(&target.name).unwrap_or_default();
            for p in std::iter::once(root).chain(&root.children) {
                let Some(rss) = p.memory_bytes else { continue };
                if p.identity.start_time == 0 {
                    continue;
                }
                let history = histories.entry((root.identity, p.identity)).or_default();
                let private_bytes = p.resources.and_then(|r| r.private_bytes);
                if let Some(bytes) = private_bytes {
                    history.private_peak = Some(history.private_peak.unwrap_or(0).max(bytes));
                }
                let mut phase = None;
                if history
                    .samples
                    .back()
                    .is_none_or(|(at, _)| *at < snap.collected_at)
                {
                    if history.samples.len() == WINDOW {
                        history.samples.pop_front();
                    }
                    history.samples.push_back((
                        snap.collected_at,
                        ExitSample {
                            at: snap.hardware.timestamp,
                            memory_bytes: Some(rss),
                            cpu_usage_percent: p.cpu_usage_percent,
                            resources: p.resources,
                        },
                    ));
                    phase = history.observe(rss, limit);
                }
                let (first, baseline) = &history.samples[0];
                let status = MemoryStatus {
                    identity: p.identity,
                    name: p.name.clone(),
                    at: snap.hardware.timestamp,
                    private_bytes,
                    private_peak_bytes: history.private_peak,
                    private_baseline_bytes: baseline.resources.and_then(|r| r.private_bytes),
                    rss_bytes: rss,
                    peak_bytes: history.peak,
                    baseline_bytes: baseline.memory_bytes.unwrap_or(rss),
                    window_ms: snap
                        .collected_at
                        .saturating_duration_since(*first)
                        .as_millis() as u64,
                    threshold_bytes: limit,
                    high: history.last_high.is_some(),
                };
                if let Some(phase) = phase {
                    emit(JournalEvent::Memory {
                        phase: phase.into(),
                        at: status.at,
                        target: target.name.clone(),
                        reason: format!(
                            "{phase} PID {} RSS {:.2} MiB",
                            p.identity.pid.0,
                            rss as f64 / 1048576.
                        ),
                        evidence: Box::new(MemoryEvidence {
                            process: status.clone(),
                            root: root.identity,
                            samples: history.samples.iter().map(|(_, s)| s.clone()).collect(),
                            host: snap.hardware.host.clone(),
                        }),
                    });
                }
                target.memory.push(status);
            }
            histories.retain(|_, h| {
                h.samples
                    .back()
                    .is_some_and(|(at, _)| *at == snap.collected_at)
            });
            self.histories.insert(target.name.clone(), histories);
        }
    }
}

#[test]
fn crossing_growth_and_recovery_have_hysteresis() {
    let mut h = History::default();
    for (rss, event) in [
        (100, None),
        (101, Some("high")),
        (99, None),
        (102, None),
        (126, None),
        (127, Some("growth")),
        (91, None),
        (90, Some("recovered")),
        (101, Some("high")),
    ] {
        assert_eq!(h.observe(rss, Some(100)), event);
    }
    assert_eq!(h.peak, 127);
    assert_eq!(History::default().observe(1000, None), None);
}

#[test]
fn memory_limits_reject_unknown_targets_zero_and_overflow() {
    for key in ["missing=1", "worker=0", "worker=17592186044416"] {
        let raw =
            format!("[collect.memory_threshold_mib]\n{key}\n[[watch]]\nname='worker'\npid=42");
        assert!(crate::config::Config::from_toml_str(&raw).is_err());
    }
}
