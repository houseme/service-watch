//! Local operator tools. Run with the Server stopped. No HTTP route or shell invocation.
use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::Path as FilePath,
};

type Output<T> = Result<T, Box<dyn std::error::Error>>;
const NOTIFICATIONS: &str = "connectivity.jsonl";
const FILES: [&str; 3] = ["server.toml", "actions.jsonl", "samples.jsonl"];

#[derive(Serialize, Deserialize)]
struct ArchiveRow {
    id: i64,
    node: String,
    recorded_at: SystemTime,
    sample: String,
}

fn private_dir(path: &FilePath) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn write_local(path: &FilePath, data: &[u8]) -> std::io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn digest(path: &FilePath) -> Output<String> {
    if !path.symlink_metadata()?.is_file() {
        return Err("expected regular file".into());
    }
    let mut f = File::open(path)?;
    let mut buf = [0; 65536];
    let mut hash = Sha256::new();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for b in hash.finalize() {
        write!(hex, "{b:02x}")?;
    }
    Ok(hex)
}

impl Database {
    async fn session(&self) -> Output<Session> {
        let (db, conn) = self.config.connect(NoTls).await?;
        let mut driver = tokio::task::JoinSet::new();
        driver.spawn(async move {
            let _ = conn.await;
        });
        Ok(Session {
            db,
            _driver: driver,
        })
    }

    async fn export(&self, file: &mut File) -> Output<u64> {
        let mut connection = self.session().await?;
        let tx = connection
            .db
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let mut last = 0i64;
        let mut count = 0;
        loop {
            let rows=tx.query("SELECT id,node,recorded_at,sample FROM service_watch_samples WHERE id>$1 ORDER BY id LIMIT 256",&[&last]).await?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                last = row.try_get(0)?;
                let item = ArchiveRow {
                    id: last,
                    node: row.try_get(1)?,
                    recorded_at: row.try_get(2)?,
                    sample: row.try_get(3)?,
                };
                serde_json::to_writer(&mut *file, &item)?;
                file.write_all(b"\n")?;
                count += 1;
            }
        }
        tx.commit().await?;
        Ok(count)
    }

    async fn import(&self, path: &FilePath, expected: &serde_json::Value) -> Output<()> {
        let mut connection = self.session().await?;
        let tx = connection.db.transaction().await?;
        tx.batch_execute(SCHEMA).await?;
        tx.batch_execute("LOCK TABLE service_watch_samples IN ACCESS EXCLUSIVE MODE NOWAIT")
            .await?;
        if !tx
            .query("SELECT 1 FROM service_watch_samples LIMIT 1", &[])
            .await?
            .is_empty()
        {
            return Err("refusing to restore over existing rows".into());
        }
        let statement=tx.prepare("INSERT INTO service_watch_samples(id,node,recorded_at,sample) VALUES ($1,$2,$3,$4)").await?;
        let mut last = 0;
        let mut count = 0u64;
        for line in BufReader::new(File::open(path)?).lines() {
            let row: ArchiveRow = serde_json::from_str(&line?)?;
            if row.id <= last {
                return Err("invalid archive order".into());
            }
            let _: Sample = serde_json::from_str(&row.sample)?;
            tx.execute(
                &statement,
                &[&row.id, &row.node, &row.recorded_at, &row.sample],
            )
            .await?;
            last = row.id;
            count += 1;
        }
        if expected["rows"] != count || expected["files"]["samples.jsonl"] != digest(path)? {
            return Err("archive changed during restore".into());
        }
        if last > 0 {
            let next = last.checked_add(1).ok_or("archive ID overflow")?;
            tx.batch_execute(&format!(
                "ALTER SEQUENCE service_watch_samples_id_seq RESTART WITH {next}"
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

impl Server {
    /// Export local configuration, audit and optional history. No environment values are serialized.
    pub async fn backup(config: &FilePath, out: &FilePath) -> Output<serde_json::Value> {
        let start = Instant::now();
        let text = fs::read_to_string(config)?;
        let server = Self::from_toml(&text)?;
        private_dir(out)?;
        write_local(&out.join(FILES[0]), text.as_bytes())?;
        let mut audit = File::create_new(out.join(FILES[1]))?;
        if let Some(path) = server.access.audit {
            std::io::copy(&mut File::open(path)?, &mut audit)?;
        }
        audit.sync_all()?;
        let mut samples = File::create_new(out.join(FILES[2]))?;
        let rows = match &server.database {
            Some(db) => db.export(&mut samples).await?,
            None => 0,
        };
        samples.sync_all()?;
        let mut files = BTreeMap::new();
        for name in FILES {
            files.insert(name, digest(&out.join(name))?);
        }
        if let Some(root) = server.offline_spool_dir {
            let path = root
                .join("connectivity")
                .join(crate::alert::spool::SPOOL_FILE);
            let mut output = File::create_new(out.join(NOTIFICATIONS))?;
            if path.try_exists()? {
                if !path.symlink_metadata()?.is_file() {
                    return Err("invalid notification spool".into());
                }
                std::io::copy(&mut File::open(path)?, &mut output)?;
            }
            output.sync_all()?;
            files.insert(NOTIFICATIONS, digest(&out.join(NOTIFICATIONS))?);
        }
        let manifest = json!({"format":1,"files":files,"rows":rows,"postgres":server.database.is_some(),"at":SystemTime::now(),"elapsed_ms":start.elapsed().as_millis()});
        write_local(
            &out.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        Ok(manifest)
    }

    pub fn verify_backup(source: &FilePath) -> Output<serde_json::Value> {
        let manifest: serde_json::Value =
            serde_json::from_reader(File::open(source.join("manifest.json"))?)?;
        if manifest["format"] != 1
            || !manifest["postgres"].is_boolean()
            || manifest["rows"].as_u64().is_none()
        {
            return Err("unknown backup format".into());
        }
        for name in FILES {
            if manifest["files"][name] != digest(&source.join(name))? {
                return Err(format!("checksum mismatch: {name}").into());
            }
        }
        let cfg: toml::Table = fs::read_to_string(source.join(FILES[0]))?
            .parse()
            .map_err(|_| "invalid backup configuration")?;
        if cfg.contains_key("offline_spool_dir") {
            if manifest["files"][NOTIFICATIONS] != digest(&source.join(NOTIFICATIONS))? {
                return Err("notification spool checksum mismatch".into());
            }
        } else if manifest["files"].get(NOTIFICATIONS).is_some() {
            return Err("unexpected notification spool".into());
        }
        Ok(manifest)
    }

    /// Restore only to a new directory and an explicitly named destination environment variable.
    pub async fn restore_backup(
        source: &FilePath,
        out: &FilePath,
        destination: Option<&str>,
    ) -> Output<serde_json::Value> {
        let start = Instant::now();
        let manifest = Self::verify_backup(source)?;
        if manifest["postgres"] != destination.is_some() {
            return Err(
                "specify a destination postgres environment key exactly for database backups"
                    .into(),
            );
        }
        let mut cfg: toml::Table = fs::read_to_string(source.join(FILES[0]))?
            .parse()
            .map_err(|_| "invalid backup configuration")?;
        if cfg.contains_key("postgres_env") != destination.is_some() {
            return Err("backup configuration mismatch".into());
        }
        private_dir(out)?;
        let path = out.canonicalize()?;
        if cfg.contains_key("audit_path") {
            cfg.insert(
                "audit_path".into(),
                toml::Value::String(path.join(FILES[1]).to_str().ok_or("invalid path")?.into()),
            );
        }
        if cfg.contains_key("offline_spool_dir") {
            let root = path.join("retries");
            private_dir(&root)?;
            let dir = root.join("connectivity");
            private_dir(&dir)?;
            let dest = dir.join(crate::alert::spool::SPOOL_FILE);
            let mut spool = File::create_new(&dest)?;
            std::io::copy(&mut File::open(source.join(NOTIFICATIONS))?, &mut spool)?;
            spool.sync_all()?;
            if digest(&dest)? != manifest["files"][NOTIFICATIONS] {
                return Err("notification spool changed during restore".into());
            }
            cfg.insert(
                "offline_spool_dir".into(),
                toml::Value::String(root.to_str().ok_or("invalid path")?.into()),
            );
        }
        if let Some(key) = destination {
            cfg.insert("postgres_env".into(), toml::Value::String(key.into()));
        }
        let text = toml::to_string(&cfg)?;
        let server = Self::from_toml(&text)?;
        let mut audit = File::create_new(path.join(FILES[1]))?;
        std::io::copy(&mut File::open(source.join(FILES[1]))?, &mut audit)?;
        audit.sync_all()?;
        if manifest["files"][FILES[1]] != digest(&path.join(FILES[1]))? {
            return Err("audit file changed during restore".into());
        }
        let staging = path.join("server.toml.pending");
        write_local(&staging, text.as_bytes())?;
        if let Some(db) = server.database {
            db.import(&source.join(FILES[2]), &manifest).await?;
        }
        fs::rename(staging, path.join(FILES[0]))?;
        Ok(
            json!({"rows":manifest["rows"],"backup_at":manifest["at"],"restored_at":SystemTime::now(),"elapsed_ms":start.elapsed().as_millis()}),
        )
    }

    /// Preview or explicitly delete rows from just one group. Never select unassigned legacy rows.
    pub async fn prune_archive(
        &self,
        group: &str,
        before: i64,
        apply: bool,
    ) -> Output<serde_json::Value> {
        if !valid(group)
            || before <= 0
            || before as u64
                >= SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)?
                    .as_secs()
        {
            return Err("expected a group and a UTC cutoff in the past".into());
        }
        let mut connection = self
            .database
            .as_ref()
            .ok_or("postgres_env required")?
            .session()
            .await?;
        let tx = connection.db.transaction().await?;
        let query = "FROM service_watch_samples WHERE starts_with(node,$1 || '/') AND recorded_at < to_timestamp($2::bigint)";
        let args: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[&group, &before];
        let rows: i64 = if apply {
            tx.execute(&format!("DELETE {query}"), args).await? as i64
        } else {
            tx.query_one(&format!("SELECT COUNT(*) {query}"), args)
                .await?
                .try_get(0)?
        };
        tx.commit().await?;
        Ok(json!({"group":group,"before":before,"deleted":apply,"rows":rows}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires two disposable, empty PostgreSQL databases SW_BACKUP_PG and SW_RESTORE_PG"]
    async fn archive_migration_restore_and_scoped_retention() {
        let root = std::env::temp_dir().join(format!(
            "sw-restore-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        private_dir(&root).unwrap();
        let config = root.join("server.toml");
        fs::write(&config, "postgres_env='SW_BACKUP_PG'").unwrap();
        let db = Database::new("SW_BACKUP_PG").unwrap();
        let source = db.session().await.unwrap();
        source.db.batch_execute(SCHEMA).await.unwrap();
        assert_eq!(
            source
                .db
                .query_one("SELECT count(*) FROM service_watch_samples", &[])
                .await
                .unwrap()
                .get::<_, i64>(0),
            0
        );
        let sample = serde_json::json!({"at":SystemTime::now(),"critical":0,"fatal":0}).to_string();
        for name in [
            "east/@old/1",
            "east/@new/2",
            "east/@new/3",
            "west/@new/4",
            "legacy",
        ] {
            source.db.execute("INSERT INTO service_watch_samples(node,recorded_at,sample) VALUES ($1,'2024-02-01T12:00:00Z',$2)",&[&name,&sample]).await.unwrap();
        }
        let backup = root.join("backup");
        let target = root.join("restored");
        let original = Server::backup(&config, &backup).await.unwrap();
        assert_eq!(original["rows"], 5);
        let restored = Server::restore_backup(&backup, &target, Some("SW_RESTORE_PG"))
            .await
            .unwrap();
        println!(
            "archive rows={} backup_ms={} restore_ms={}",
            restored["rows"], original["elapsed_ms"], restored["elapsed_ms"]
        );
        assert!(
            Server::restore_backup(&backup, &root.join("duplicate"), Some("SW_RESTORE_PG"))
                .await
                .is_err()
        );
        let server =
            Server::from_toml(&fs::read_to_string(target.join("server.toml")).unwrap()).unwrap();
        let usage = server.usage_report("east", "2024-02").await.unwrap();
        assert_eq!(usage["active_node_days"], 2);
        let archive = server.database.as_ref().unwrap();
        let mut workers = tokio::task::JoinSet::new();
        archive.start(&mut workers);
        let one = archive
            .history("@new/2", "east", false, None, 100)
            .await
            .unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].archive_id, Some(2));
        assert_eq!(
            server
                .prune_archive("east", 1710000000, false)
                .await
                .unwrap()["rows"],
            3
        );
        assert_eq!(
            server
                .prune_archive("east", 1710000000, true)
                .await
                .unwrap()["rows"],
            3
        );
        assert_eq!(
            server
                .prune_archive("east", 1710000000, false)
                .await
                .unwrap()["rows"],
            0
        );
        assert_eq!(
            server.usage_report("west", "2024-02").await.unwrap()["active_node_days"],
            1
        );
        assert_eq!(
            archive
                .history("legacy", "", true, None, 100)
                .await
                .unwrap()
                .len(),
            1
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn restored_notifications_use_a_private_copy() {
        let root = std::env::temp_dir().join(format!(
            "sw-pending-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        private_dir(&root).unwrap();
        let original = root.join("connectivity");
        private_dir(&original).unwrap();
        let source = original.join("pending.jsonl");
        fs::write(&source, b"pending\n").unwrap();
        let config = root.join("source.toml");
        fs::write(
            &config,
            format!(
                "offline_webhook_env='CARGO_PKG_REPOSITORY'\noffline_spool_dir={}",
                toml::Value::String(root.to_string_lossy().to_string())
            ),
        )
        .unwrap();
        let backup = root.join("backup");
        let dest = root.join("destination");
        Server::backup(&config, &backup).await.unwrap();
        Server::restore_backup(&backup, &dest, None).await.unwrap();
        let restored =
            Server::from_toml(&fs::read_to_string(dest.join("server.toml")).unwrap()).unwrap();
        let file = restored
            .offline_spool_dir
            .unwrap()
            .join("connectivity/pending.jsonl");
        assert!(file.starts_with(dest.canonicalize().unwrap()));
        assert_eq!(fs::read(file).unwrap(), b"pending\n");
        fs::write(backup.join(NOTIFICATIONS), b"other").unwrap();
        assert!(Server::verify_backup(&backup).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn backup_round_trip_refuses_overwrite_and_corruption() {
        let root = std::env::temp_dir().join(format!(
            "sw-export-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        private_dir(&root).unwrap();
        let cfg = root.join("config.toml");
        let archive = root.join("archive");
        let target = root.join("target");
        let audit = root.join("log");
        fs::write(&audit, b"{}\n").unwrap();
        fs::write(
            &cfg,
            format!(
                "audit_path={}\n",
                toml::Value::String(audit.to_str().unwrap().into())
            ),
        )
        .unwrap();
        Server::backup(&cfg, &archive).await.unwrap();
        Server::restore_backup(&archive, &target, None)
            .await
            .unwrap();
        assert_eq!(fs::read(target.join("actions.jsonl")).unwrap(), b"{}\n");
        assert!(
            Server::restore_backup(&archive, &target, None)
                .await
                .is_err()
        );
        fs::write(archive.join("samples.jsonl"), "changed").unwrap();
        assert!(Server::verify_backup(&archive).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
