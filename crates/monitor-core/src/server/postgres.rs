//! A single bounded queue isolates collection from a slow or unavailable archive.
use super::*;
use tokio::sync::{mpsc, oneshot};
use tokio_postgres::{Client, NoTls, config::Host, types::Type};

const MAX_BATCH: usize = 64;

enum Job {
    Save(String, Sample),
    Read(String, i64, i64, oneshot::Sender<Vec<Sample>>),
}

// A timed-out statement can leave the socket driver pending indefinitely.
// Keep its lifetime tied to the session, including during schema setup.
struct Session {
    db: Client,
    _driver: tokio::task::JoinSet<()>,
}
pub(super) struct Database {
    config: tokio_postgres::Config,
    tx: mpsc::Sender<Job>,
    rx: Mutex<Option<mpsc::Receiver<Job>>>,
}

impl Database {
    pub(super) fn new(key: &str) -> Result<Self, String> {
        let config: tokio_postgres::Config = std::env::var(key)
            .map_err(|_| "missing PostgreSQL DSN")?
            .parse()
            .map_err(|_| "invalid PostgreSQL DSN")?;
        // NoTls is restricted to literal loopback, including hostaddr overrides.
        if !matches!(config.get_hosts(),[Host::Tcp(host)] if host.parse::<std::net::IpAddr>().is_ok_and(|ip|ip.is_loopback()))
            || !config.get_hostaddrs().is_empty()
        {
            return Err("PostgreSQL requires a single loopback IP".into());
        }
        let (tx, rx) = mpsc::channel(1024);
        Ok(Self {
            config,
            tx,
            rx: Mutex::new(Some(rx)),
        })
    }
    pub(super) fn start(&self, workers: &mut tokio::task::JoinSet<()>) {
        let mut rx = self.rx.lock().unwrap().take().unwrap();
        let config = self.config.clone();
        workers.spawn(async move {
            let mut session = None;
            let mut batch = Vec::with_capacity(MAX_BATCH);
            // Only coalesce work already in the queue, never wait to fill a batch.
            while rx.recv_many(&mut batch, MAX_BATCH).await > 0 {
                let mut jobs = batch.drain(..).peekable();
                while let Some(job) = jobs.next() {
                    let outcome = tokio::time::timeout(
                        Duration::from_secs(5),
                        execute(&config, &mut session, job, &mut jobs),
                    )
                    .await;
                    if !matches!(outcome, Ok(Ok(()))) {
                        session = None;
                        eprintln!("PostgreSQL archive unavailable, operation dropped");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        });
    }
    pub(super) fn enqueue(&self, node: &str, sample: &Sample) {
        if self
            .tx
            .try_send(Job::Save(node.into(), sample.clone()))
            .is_err()
        {
            eprintln!("PostgreSQL archive queue full, sample dropped");
        }
    }
    pub(super) async fn history(
        &self,
        node: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Sample>, ()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send(Job::Read(
                node.into(),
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
    config: &tokio_postgres::Config,
    session: &'a mut Option<Session>,
) -> Result<&'a Client, tokio_postgres::Error> {
    if session.as_ref().is_none_or(|s| s.db.is_closed()) {
        let (db, connection) = config.connect(NoTls).await?;
        let mut driver = tokio::task::JoinSet::new();
        driver.spawn(async move {
            let _ = connection.await;
        });
        db.batch_execute("CREATE TABLE IF NOT EXISTS service_watch_samples (
            id BIGSERIAL PRIMARY KEY, node TEXT NOT NULL, recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(), sample TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS service_watch_node_id ON service_watch_samples(node,id DESC)").await?;
        *session = Some(Session {
            db,
            _driver: driver,
        });
    }
    Ok(&session.as_ref().unwrap().db)
}

async fn execute(
    config: &tokio_postgres::Config,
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
        Job::Read(name, before, limit, tx) => {
            if tx.is_closed() {
                return Ok(());
            }
            let db = database(config, session).await?;
            let rows = db
                .query_typed(
                    "SELECT id,sample FROM service_watch_samples
                 WHERE node=$1 AND id<$2 ORDER BY id DESC LIMIT $3",
                    &[
                        (&name, Type::TEXT),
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
    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database in SW_TEST_PG"]
    async fn reconnect_and_read_by_node() {
        let node = format!("test-{:?}", SystemTime::now());
        let db = Database::new("SW_TEST_PG").unwrap();
        let mut workers = tokio::task::JoinSet::new();
        // Queue everything before starting the worker so one batch must stop at the read.
        let save = |n| {
            db.enqueue(
                &node,
                &Sample {
                    archive_id: None,
                    at: SystemTime::now(),
                    cpu_percent: None,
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
            .try_send(Job::Read(node.clone(), i64::MAX, 2, tx))
            .unwrap();
        save(2);
        db.start(&mut workers);
        let before_last = rx.await.unwrap();
        assert_eq!(
            before_last.iter().map(|s| s.critical).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(db.history(&node, None, HISTORY_CAP).await.unwrap().len(), 3);
        drop(workers);
        let db = Database::new("SW_TEST_PG").unwrap();
        let mut workers = tokio::task::JoinSet::new();
        db.start(&mut workers);
        let saved = db.history(&node, None, HISTORY_CAP).await.unwrap();
        assert_eq!(
            db.history(&node, None, 2)
                .await
                .unwrap()
                .iter()
                .map(|s| s.critical)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            db.history(&node, saved[2].archive_id, 1).await.unwrap()[0].critical,
            1
        );
        assert_eq!(
            db.history(&node, saved[1].archive_id, HISTORY_CAP)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            saved.iter().map(|s| s.critical).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(
            db.history(&format!("{node}-other"), None, HISTORY_CAP)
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
        config: format!("host=127.0.0.1 port={port} user=test")
            .parse()
            .unwrap(),
        tx,
        rx: Mutex::new(Some(rx)),
    };
    let mut workers = tokio::task::JoinSet::new();
    db.start(&mut workers);
    assert!(db.history("offline", None, HISTORY_CAP).await.is_err());
    db.enqueue(
        "live",
        &Sample {
            archive_id: None,
            at: SystemTime::now(),
            cpu_percent: Some(1.),
            memory_used_bytes: None,
            critical: 0,
            fatal: 0,
        },
    );
    assert_eq!(db.tx.capacity(), 3);
}
