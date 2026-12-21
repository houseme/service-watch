//! A single bounded queue isolates collection from a slow or unavailable archive.
use super::*;
use tokio::sync::{mpsc, oneshot};
use tokio_postgres::{Client, NoTls, config::Host};

enum Job {
    Save(String, Sample),
    Read(String, i64, oneshot::Sender<Vec<Sample>>),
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
            let mut client = None;
            while let Some(job) = rx.recv().await {
                let outcome = tokio::time::timeout(
                    Duration::from_secs(5),
                    execute(&config, &mut client, job),
                )
                .await;
                if !matches!(outcome, Ok(Ok(()))) {
                    client = None;
                    eprintln!("PostgreSQL archive unavailable, operation dropped");
                    tokio::time::sleep(Duration::from_secs(1)).await;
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
    pub(super) async fn history(&self, node: &str, before: Option<i64>) -> Result<Vec<Sample>, ()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send(Job::Read(node.into(), before.unwrap_or(i64::MAX), tx))
            .map_err(|_| ())?;
        tokio::time::timeout(Duration::from_secs(6), rx)
            .await
            .map_err(|_| ())?
            .map_err(|_| ())
    }
}

async fn execute(
    config: &tokio_postgres::Config,
    client: &mut Option<Client>,
    job: Job,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if matches!(&job,Job::Read(_,_,tx) if tx.is_closed()) {
        return Ok(());
    }
    if client.as_ref().is_none_or(Client::is_closed) {
        let (db, connection) = config.connect(NoTls).await?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        db.batch_execute("CREATE TABLE IF NOT EXISTS service_watch_samples (
            id BIGSERIAL PRIMARY KEY, node TEXT NOT NULL, recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(), sample TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS service_watch_node_id ON service_watch_samples(node,id DESC)").await?;
        *client = Some(db);
    }
    let db = client.as_ref().unwrap();
    match job {
        Job::Save(name, sample) => {
            let json = serde_json::to_string(&sample)?;
            db.execute(
                "INSERT INTO service_watch_samples(node,sample) VALUES ($1,$2)",
                &[&name, &json],
            )
            .await?;
        }
        Job::Read(name, before, tx) => {
            let rows=db.query("SELECT id,sample FROM service_watch_samples WHERE node=$1 AND id<$2 ORDER BY id DESC LIMIT 720",&[&name,&before]).await?;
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
        db.start(&mut workers);
        for n in 0..3 {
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
        }
        assert_eq!(db.history(&node, None).await.unwrap().len(), 3);
        drop(workers);
        let db = Database::new("SW_TEST_PG").unwrap();
        let mut workers = tokio::task::JoinSet::new();
        db.start(&mut workers);
        let saved = db.history(&node, None).await.unwrap();
        assert_eq!(
            db.history(&node, saved[1].archive_id).await.unwrap().len(),
            1
        );
        assert_eq!(
            saved.iter().map(|s| s.critical).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(
            db.history(&format!("{node}-other"), None)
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
    assert!(db.history("offline", None).await.is_err());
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
