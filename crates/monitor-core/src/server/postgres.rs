//! A single bounded queue isolates collection from a slow or unavailable archive.
use super::*;
use tokio::sync::{mpsc, oneshot};
use tokio_postgres::{Client, NoTls, config::Host, types::Type};

const MAX_BATCH: usize = 64;
const SCHEMA:&str="CREATE TABLE IF NOT EXISTS service_watch_samples (
            id BIGSERIAL PRIMARY KEY, node TEXT NOT NULL, recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(), sample TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS service_watch_node_id ON service_watch_samples(node,id DESC)";
mod maintenance;

// Group and name cannot contain '/'. Old rows have no group attribution.
pub(super) fn archive_key(group: &str, node: &str) -> String {
    if group.is_empty() {
        node.to_owned()
    } else {
        format!("{group}/{node}")
    }
}

impl Server {
    /// Operator-only local report. Counts observations, never invoices.
    pub async fn usage_report(
        &self,
        group: &str,
        period: &str,
    ) -> Result<serde_json::Value, String> {
        let (year, month) = period
            .split_once('-')
            .filter(|(y, m)| {
                y.len() == 4
                    && m.len() == 2
                    && y.bytes().chain(m.bytes()).all(|c| c.is_ascii_digit())
            })
            .ok_or("expected UTC month YYYY-MM")?;
        let year: i32 = year.parse().map_err(|_| "invalid year")?;
        let month: i32 = month.parse().map_err(|_| "invalid month")?;
        if year < 1 || !(1..=12).contains(&month) || !valid(group) {
            return Err("expected named group and valid UTC month YYYY-MM".into());
        }
        let db = self
            .database
            .as_ref()
            .ok_or("usage reporting requires postgres_env")?;
        let rows = tokio::time::timeout(Duration::from_secs(30), db.monthly(group, year, month))
            .await
            .map_err(|_| "usage query timed out")?
            .map_err(|_| "usage query failed; check archive availability and read permissions")?;
        let mut daily = BTreeMap::<String, i64>::new();
        let mut active_nodes = 0;
        for row in rows {
            let count: i64 = row.get(1);
            if let Some(day) = row.get::<_, Option<String>>(0) {
                daily.insert(day, count);
            } else {
                active_nodes = count;
            }
        }
        let days = match month {
            2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let missing = (1..=days)
            .map(|day| format!("{period}-{day:02}"))
            .filter(|day| !daily.contains_key(day))
            .collect::<Vec<_>>();
        Ok(serde_json::json!({
            "days_without_samples":missing,
            "basis":"archived_node_days_utc", "provisional":true,
            "group":group, "month":period, "active_nodes":active_nodes,
            "active_node_days":daily.values().sum::<i64>(),
            "days_with_samples":daily.len(), "daily":daily,
        }))
    }
}

enum Job {
    Save(String, Box<Sample>),
    Read(Vec<String>, i64, i64, oneshot::Sender<Vec<Sample>>),
}

// A timed-out statement can leave the socket driver pending indefinitely.
// Keep its lifetime tied to the session, including during schema setup.
struct Session {
    db: Client,
    _driver: tokio::task::JoinSet<()>,
}
#[derive(Default, Serialize)]
struct ArchiveStats {
    dropped: u64,
    unconfirmed: u64,
    read_failures: u64,
    saved: u64,
    last_success: Option<SystemTime>,
}
#[derive(Clone)]
struct ConnectionConfig {
    pg: tokio_postgres::Config,
    tls: Option<tokio_postgres_rustls::MakeRustlsConnect>,
}

impl ConnectionConfig {
    fn parse(dsn: &str, tls: Option<&ClientTls>) -> Result<Self, String> {
        use tokio_postgres::config::{SslMode, SslNegotiation};
        let mut pg: tokio_postgres::Config = dsn.parse().map_err(|_| "invalid PostgreSQL DSN")?;
        let [Host::Tcp(host)] = pg.get_hosts() else {
            return Err("PostgreSQL requires one TCP host".into());
        };
        if host.is_empty() || !pg.get_hostaddrs().is_empty() {
            return Err("PostgreSQL requires a single host without hostaddr".into());
        }
        let tls = if let Some(settings) = tls {
            if pg.get_ssl_mode() == SslMode::Disable {
                return Err("postgres_tls conflicts with sslmode=disable".into());
            }
            pg.ssl_mode(SslMode::Require);
            Some(crate::tls::postgres(
                settings,
                pg.get_ssl_negotiation() == SslNegotiation::Direct,
            )?)
        } else {
            if !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                || pg.get_ssl_mode() == SslMode::Require
            {
                return Err(
                    "PostgreSQL requires a single loopback IP or configured postgres_tls".into(),
                );
            }
            None
        };
        Ok(Self { pg, tls })
    }

    async fn connect(&self) -> Result<Session, tokio_postgres::Error> {
        let mut driver = tokio::task::JoinSet::new();
        let db = match &self.tls {
            Some(tls) => {
                let (db, conn) = self.pg.connect(tls.clone()).await?;
                driver.spawn(async move {
                    let _ = conn.await;
                });
                db
            }
            None => {
                let (db, conn) = self.pg.connect(NoTls).await?;
                driver.spawn(async move {
                    let _ = conn.await;
                });
                db
            }
        };
        Ok(Session {
            db,
            _driver: driver,
        })
    }
}

pub(super) struct Database {
    stats: Arc<Mutex<ArchiveStats>>,
    config: ConnectionConfig,
    tx: mpsc::Sender<Job>,
    rx: Mutex<Option<mpsc::Receiver<Job>>>,
}

impl Database {
    pub(super) fn new(key: &str, tls: Option<&ClientTls>) -> Result<Self, String> {
        let config = ConnectionConfig::parse(
            &std::env::var(key).map_err(|_| "missing PostgreSQL DSN")?,
            tls,
        )?;
        let (tx, rx) = mpsc::channel(1024);
        Ok(Self {
            config,
            tx,
            rx: Mutex::new(Some(rx)),
            stats: Default::default(),
        })
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        let stats = self.stats.lock().unwrap();
        let mut v = serde_json::json!(&*stats);
        v["queue_depth"] = serde_json::json!(self.tx.max_capacity() - self.tx.capacity());
        v
    }
    // Independent read-only connection. A monthly scan must not block the
    // bounded live archive worker or create tables on an empty database.
    async fn monthly(
        &self,
        group: &str,
        year: i32,
        month: i32,
    ) -> Result<Vec<tokio_postgres::Row>, tokio_postgres::Error> {
        let session = self.config.connect().await?;
        session.db.query_typed(
            "WITH period AS (SELECT make_date($1,$2,1)::timestamp AS start_at),
             activity AS (
                 SELECT DISTINCT CASE WHEN split_part(node,'/',2) LIKE '@%' THEN split_part(node,'/',2) ELSE node END AS node, (recorded_at AT TIME ZONE 'UTC')::date AS day
                 FROM service_watch_samples, period
                 WHERE recorded_at >= (start_at AT TIME ZONE 'UTC')
                   AND recorded_at < ((start_at + interval '1 month') AT TIME ZONE 'UTC')
                   AND starts_with(node, $3 || '/')
             )
             SELECT to_char(day, 'YYYY-MM-DD'), count(DISTINCT node)
             FROM activity GROUP BY GROUPING SETS ((day), ()) ORDER BY day NULLS LAST",
            &[
                (&year, Type::INT4),
                (&month, Type::INT4),
                (&group, Type::TEXT),
            ],
        )
        .await
    }

    pub(super) fn start(&self, workers: &mut tokio::task::JoinSet<()>) {
        let mut rx = self.rx.lock().unwrap().take().unwrap();
        let stats = self.stats.clone();
        let config = self.config.clone();
        workers.spawn(async move {
            let mut session = None;
            let mut batch = Vec::with_capacity(MAX_BATCH);
            // Only coalesce work already in the queue, never wait to fill a batch.
            while rx.recv_many(&mut batch, MAX_BATCH).await > 0 {
                let mut jobs = batch.drain(..).peekable();
                while let Some(job) = jobs.next() {
                    let write = matches!(&job, Job::Save(..));
                    let before = jobs.len();
                    let outcome = tokio::time::timeout(
                        Duration::from_secs(5),
                        execute(&config, &mut session, job, &mut jobs),
                    )
                    .await;
                    let count = (before - jobs.len() + 1) as u64;
                    if !matches!(outcome, Ok(Ok(()))) {
                        if write {
                            stats.lock().unwrap().unconfirmed += count;
                        } else {
                            stats.lock().unwrap().read_failures += 1;
                        }
                        session = None;
                        eprintln!("PostgreSQL archive unavailable, operation dropped");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    } else if write {
                        let mut s = stats.lock().unwrap();
                        s.saved += count;
                        s.last_success = Some(SystemTime::now());
                    }
                }
            }
        });
    }
    pub(super) fn enqueue(&self, node: &str, sample: &Sample) {
        // Reserve first so an unavailable archive never allocates a sample.
        if let Ok(slot) = self.tx.try_reserve() {
            slot.send(Job::Save(node.into(), Box::new(sample.clone())));
        } else {
            self.stats.lock().unwrap().dropped += 1;
            eprintln!("PostgreSQL archive queue full, sample dropped");
        }
    }
    pub(super) async fn history(
        &self,
        node: &str,
        group: &str,
        include_legacy: bool,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Sample>, ()> {
        let (tx, rx) = oneshot::channel();
        let mut keys = vec![archive_key(group, node)];
        if include_legacy && !group.is_empty() {
            keys.push(node.to_owned());
        }
        self.tx
            .try_send(Job::Read(
                keys,
                before.unwrap_or(i64::MAX),
                limit as i64,
                tx,
            ))
            .map_err(|_| ())?;
        tokio::time::timeout(Duration::from_secs(6), rx)
            .await
            .map_err(|_| ())?
            .map_err(|_| ())
    }
}

async fn database<'a>(
    config: &ConnectionConfig,
    session: &'a mut Option<Session>,
) -> Result<&'a Client, tokio_postgres::Error> {
    if session.as_ref().is_none_or(|s| s.db.is_closed()) {
        let next = config.connect().await?;
        next.db.batch_execute(SCHEMA).await?;
        *session = Some(next);
    }
    Ok(&session.as_ref().unwrap().db)
}

async fn execute(
    config: &ConnectionConfig,
    session: &mut Option<Session>,
    job: Job,
    jobs: &mut std::iter::Peekable<impl Iterator<Item = Job>>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    match job {
        Job::Save(name, sample) => {
            let mut names = vec![name];
            let mut samples = vec![serde_json::to_string(&sample)?];
            // A queued read is a FIFO barrier. Never let it observe later writes.
            while let Some(Job::Save(name, sample)) = jobs.next_if(|j| matches!(j, Job::Save(..))) {
                names.push(name);
                samples.push(serde_json::to_string(&sample)?);
            }
            let db = database(config, session).await?;
            db.execute_typed(
                "INSERT INTO service_watch_samples(node,sample)
                 SELECT node,sample FROM unnest($1,$2) WITH ORDINALITY AS batch(node,sample,ord)
                 ORDER BY ord",
                &[(&names, Type::TEXT_ARRAY), (&samples, Type::TEXT_ARRAY)],
            )
            .await?;
        }
        Job::Read(keys, before, limit, tx) => {
            if tx.is_closed() {
                return Ok(());
            }
            let db = database(config, session).await?;
            let rows = db
                .query_typed(
                    "SELECT id,sample FROM service_watch_samples
                 WHERE node=ANY($1) AND id<$2 ORDER BY id DESC LIMIT $3",
                    &[
                        (&keys, Type::TEXT_ARRAY),
                        (&before, Type::INT8),
                        (&limit, Type::INT8),
                    ],
                )
                .await?;
            let mut samples = Vec::with_capacity(rows.len());
            for row in rows.iter().rev() {
                let mut sample: Sample = serde_json::from_str(row.try_get::<_, &str>(1)?)?;
                sample.archive_id = Some(row.try_get(0)?);
                samples.push(sample);
            }
            let _ = tx.send(samples);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_tls_requires_verified_transport_for_non_loopback_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["db.example.org".into()]).unwrap();
        let ca = dir.path().join("root.pem");
        std::fs::write(&ca, cert.cert.pem()).unwrap();
        let tls = ClientTls {
            ca_cert: Some(ca),
            ..Default::default()
        };
        let remote = "host=db.example.org user=test";
        assert!(ConnectionConfig::parse(remote, None).is_err());
        assert!(ConnectionConfig::parse(remote, Some(&ClientTls::default())).is_err());
        assert!(
            ConnectionConfig::parse("host=db.example.org sslmode=disable", Some(&tls)).is_err()
        );
        assert!(ConnectionConfig::parse("host=127.0.0.1 sslmode=require", None).is_err());
        assert!(
            ConnectionConfig::parse("host=db.example.org hostaddr=127.0.0.1", Some(&tls)).is_err()
        );
        let config = ConnectionConfig::parse(remote, Some(&tls)).unwrap();
        assert_eq!(
            config.pg.get_ssl_mode(),
            tokio_postgres::config::SslMode::Require
        );
        assert!(config.tls.is_some());
        assert!(Server::from_toml("[postgres_tls]\nca_cert='ca.crt'").is_err());
    }
    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database in SW_TEST_PG"]
    async fn reconnect_and_read_by_node() {
        let node = format!("test-{:?}", SystemTime::now());
        let db = Database::new("SW_TEST_PG", None).unwrap();
        let mut workers = tokio::task::JoinSet::new();
        // Queue everything before starting the worker so one batch must stop at the read.
        let save = |n| {
            db.enqueue(
                &node,
                &Sample {
                    archive_id: None,
                    at: SystemTime::now(),
                    cpu_percent: None,
                    collection: Some(crate::model::control::CollectionStats {
                        interval_ms: 5000,
                        duration_ms: 23,
                        age_ms: 220,
                        stale: false,
                        unavailable: false,
                    }),
                    host: Some(crate::model::snapshot::HostMetrics {
                        net_tx_errors_total: Some(n),
                        ..Default::default()
                    }),
                    services: None,
                    memory_used_bytes: None,
                    critical: n,
                    fatal: 0,
                },
            );
        };
        save(0);
        save(1);
        let (tx, rx) = oneshot::channel();
        db.tx
            .try_send(Job::Read(vec![node.clone()], i64::MAX, 2, tx))
            .unwrap();
        save(2);
        db.start(&mut workers);
        let before_last = rx.await.unwrap();
        assert!(db.diagnostics()["saved"].as_u64().unwrap() >= 2);
        assert_eq!(
            before_last.iter().map(|s| s.critical).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(
            db.history(&node, "", true, None, HISTORY_CAP)
                .await
                .unwrap()
                .len(),
            3
        );
        drop(workers);
        let db = Database::new("SW_TEST_PG", None).unwrap();
        let mut workers = tokio::task::JoinSet::new();
        db.start(&mut workers);
        let saved = db
            .history(&node, "", true, None, HISTORY_CAP)
            .await
            .unwrap();
        assert_eq!(saved[2].collection.unwrap().duration_ms, 23);
        assert_eq!(saved[2].host.as_ref().unwrap().net_tx_errors_total, Some(2));
        assert_eq!(
            db.history(&node, "", true, None, 2)
                .await
                .unwrap()
                .iter()
                .map(|s| s.critical)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            db.history(&node, "", true, saved[2].archive_id, 1)
                .await
                .unwrap()[0]
                .critical,
            1
        );
        assert_eq!(
            db.history(&node, "", true, saved[1].archive_id, HISTORY_CAP)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            saved.iter().map(|s| s.critical).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        // Month boundaries use UTC regardless of database session timezone.
        let group = format!(
            "g{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let (client, conn) = db.config.pg.connect(NoTls).await.unwrap();
        let driver = tokio::spawn(conn);
        client
            .execute(
                "INSERT INTO service_watch_samples(node,recorded_at,sample)
            VALUES ($1,'2024-01-31 23:59:59+00','{}'),
                   ($1,'2024-02-01 00:00:00+00','{}'),
                   ($1,'2024-02-01 12:00:00+00','{}'),
                   ($1,'2024-02-29 23:59:59+00','{}'),
                   ($2,'2024-02-29 23:59:59+00','{}'),
                   ($2,'2024-03-01 00:00:00+00','{}'),
                   ($3,'2024-02-01 00:00:00+00','{}')",
                &[
                    &archive_key(&group, "a"),
                    &archive_key(&group, "b"),
                    &archive_key(&format!("{group}2"), "c"),
                ],
            )
            .await
            .unwrap();
        let server = Server::from_toml("postgres_env='SW_TEST_PG'").unwrap();
        let report = server.usage_report(&group, "2024-02").await.unwrap();
        assert_eq!(report["active_nodes"], 2);
        assert_eq!(report["active_node_days"], 3);
        assert_eq!(report["days_without_samples"].as_array().unwrap().len(), 27);
        assert_eq!(report["days_without_samples"][0], "2024-02-02");
        assert_eq!(
            report["daily"],
            serde_json::json!({"2024-02-01":1,"2024-02-29":2})
        );
        assert_eq!(
            server.usage_report(&group, "2024-04").await.unwrap()["active_nodes"],
            0
        );
        assert!(server.usage_report(&group, "2024-13").await.is_err());
        driver.abort();
        // Same node name after reassignment. Untagged legacy rows stay global.
        let old_group = format!("{group}-west");
        let new_group = format!("{group}-east");
        for (group, critical) in [(&old_group, 4), (&new_group, 5)] {
            let mut sample = saved[0].clone();
            sample.critical = critical;
            db.enqueue(&archive_key(group, &node), &sample);
        }
        for (legacy, expected) in [(false, vec![5]), (true, vec![0, 1, 2, 5])] {
            let rows = db
                .history(&node, &new_group, legacy, None, HISTORY_CAP)
                .await
                .unwrap();
            assert_eq!(
                rows.iter().map(|s| s.critical).collect::<Vec<_>>(),
                expected
            );
        }
        assert!(
            db.history(&format!("{node}-other"), "", true, None, HISTORY_CAP)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn unreachable_archive_fails_history_without_blocking_collection() {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    let (tx, rx) = mpsc::channel(4);
    let db = Database {
        config: ConnectionConfig::parse(&format!("host=127.0.0.1 port={port} user=test"), None)
            .unwrap(),
        tx,
        rx: Mutex::new(Some(rx)),
        stats: Default::default(),
    };
    let mut workers = tokio::task::JoinSet::new();
    db.start(&mut workers);
    assert!(
        db.history("offline", "", true, None, HISTORY_CAP)
            .await
            .is_err()
    );
    db.enqueue(
        "live",
        &Sample {
            archive_id: None,
            at: SystemTime::now(),
            cpu_percent: Some(1.),
            collection: None,
            host: None,
            services: None,
            memory_used_bytes: None,
            critical: 0,
            fatal: 0,
        },
    );
    assert_eq!(db.tx.capacity(), 3);
}
