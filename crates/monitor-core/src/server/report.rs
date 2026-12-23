//! Session counters are updated on intake. Reports never poll agents or depend
//! on the finite event ring, successful-sample history, or archive availability.
use super::*;

#[derive(Default, Serialize)]
pub(super) struct Observations {
    disconnects: u64,
    reconnects: u64,
    unexpected_exits: u64,
    spawn_failures: u64,
}

impl Observations {
    pub(super) fn record(
        &mut self,
        old: &Health,
        new: &Health,
        connected_before: bool,
    ) -> (u64, u64) {
        if connected_before {
            match (old.error, new.error) {
                (None, Some(_)) => self.disconnects += 1,
                (Some(_), None) => self.reconnects += 1,
                _ => {}
            }
        }
        // Do not import an agent's lifetime counters on first contact, across
        // a gap, or on a counter reset. A recovered exit is still observable.
        let delta = |before: Option<u64>, after: Option<u64>| {
            before.zip(after).map_or(0, |(a, b)| b.saturating_sub(a))
        };
        let exits = delta(old.exits, new.exits);
        self.unexpected_exits = self.unexpected_exits.saturating_add(exits);
        let failures = delta(old.failures, new.failures);
        self.spawn_failures = self.spawn_failures.saturating_add(failures);
        (exits, failures)
    }
}

#[derive(Default, Serialize)]
struct Counts {
    configured: usize,
    managed: usize,
    connected_once: usize,
    online: usize,
    offline: usize,
    pending: usize,
    needs_attention: usize,
    services: u64,
    services_running: u64,
    fatal_targets: u64,
    #[serde(flatten)]
    observed: Observations,
}

impl Counts {
    fn add(&mut self, source: &Source, reading: &Reading) {
        self.configured += 1;
        self.managed += usize::from(source.managed);
        self.connected_once += usize::from(reading.last_success.is_some());
        let obs = &reading.observed;
        self.observed.disconnects += obs.disconnects;
        self.observed.reconnects += obs.reconnects;
        self.observed.unexpected_exits = self
            .observed
            .unexpected_exits
            .saturating_add(obs.unexpected_exits);
        self.observed.spawn_failures = self
            .observed
            .spawn_failures
            .saturating_add(obs.spawn_failures);
        // The last good snapshot on an offline node is historical evidence.
        if reading.error.is_some() {
            self.offline += 1;
        } else if let Some(m) = reading.metrics() {
            self.online += 1;
            self.services = self.services.saturating_add(m.services_total);
            self.services_running = self.services_running.saturating_add(m.services_running);
            self.fatal_targets = self.fatal_targets.saturating_add(m.fatal_targets);
            self.needs_attention += usize::from(reading.health().needs_attention());
        } else {
            self.pending += 1;
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct ReportQuery {
    group: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Report {
    started_at: SystemTime,
    generated_at: SystemTime,
    total: Counts,
    groups: BTreeMap<String, Counts>,
}

pub(super) async fn snapshot(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    axum::extract::Query(query): axum::extract::Query<ReportQuery>,
) -> Result<Json<Report>, StatusCode> {
    let mut total = Counts::default();
    let mut groups = BTreeMap::<String, Counts>::new();
    for source in fleet.sources.values() {
        if !actor.allows(source) || query.group.as_ref().is_some_and(|g| g != &source.group) {
            continue;
        }
        let group = groups.entry(source.group.clone()).or_default();
        let reading = source.reading.lock().unwrap();
        group.add(source, &reading);
        total.add(source, &reading);
    }
    if query.group.is_some() && groups.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(Report {
        started_at: fleet.started_at,
        generated_at: SystemTime::now(),
        total,
        groups,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_totals_exclude_stale_samples_and_dont_charge_gaps() {
        let server = Server::from_toml("[[nodes]]\nname='a'\nurl='http://127.0.0.1'").unwrap();
        let source = &server.sources["a"];
        let mut r = Reading::default();
        let sample = |r: &mut Reading, error, count| {
            let previous = r.health();
            r.error = error;
            if error.is_none() {
                r.pushed = Some(MetricsReport {
                    services_total: 4,
                    services_running: 3,
                    checks_warning: 1,
                    unexpected_exits_total: count,
                    spawn_failures_total: count,
                    ..Default::default()
                });
            }
            server.record("a", r, previous);
        };
        sample(&mut r, Some("unreachable"), 0);
        sample(&mut r, None, 7);
        sample(&mut r, None, 9);
        sample(&mut r, Some("unreachable"), 0);
        sample(&mut r, Some("unreachable"), 0);
        let mut offline = Counts::default();
        offline.add(source, &r);
        assert_eq!(offline.offline, 1);
        assert_eq!(offline.services, 0);
        assert_eq!(offline.needs_attention, 0);
        assert_eq!(offline.observed.disconnects, 1);
        assert_eq!(offline.observed.reconnects, 0);
        sample(&mut r, None, 20);
        sample(&mut r, None, 1);
        sample(&mut r, None, 3);
        let mut live = Counts::default();
        live.add(source, &r);
        assert_eq!(live.needs_attention, 1);
        assert_eq!(live.services_running, 3);
        assert_eq!(live.observed.disconnects, 1);
        assert_eq!(live.observed.reconnects, 1);
        assert_eq!(live.observed.unexpected_exits, 4);
        assert_eq!(live.observed.spawn_failures, 4);
        let events = server.events.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.spawn_failures > 0)
                .map(|e| e.spawn_failures)
                .collect::<Vec<_>>(),
            vec![2, 2]
        );
    }
}
