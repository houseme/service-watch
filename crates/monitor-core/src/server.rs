//! Fleet polling and signed metrics intake. Management is opt-in.
use crate::model::control::{CollectionStats, MetricsReport, Overview};
use crate::tls::{ClientTls, RustlsConfig};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use url::Url;
#[cfg(feature = "desktop")]
pub mod desktop;
mod operations;
mod report;
use operations::Actor;
#[cfg(feature = "postgres")]
mod postgres;

const EVENT_CAP: usize = 1024;
const HISTORY_CAP: usize = 720;
const DASHBOARD: &str = include_str!("fleet.html");

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    listen: Option<SocketAddr>,
    tls_cert: Option<std::path::PathBuf>,
    tls_key: Option<std::path::PathBuf>,
    client_ca_cert: Option<std::path::PathBuf>,
    offline_webhook_tls: Option<ClientTls>,
    allow_non_loopback: bool,
    interval_secs: Option<u64>,
    max_concurrent_polls: Option<usize>,
    offline_webhook_env: Option<String>,
    offline_spool_dir: Option<std::path::PathBuf>,
    nodes: Vec<Node>,
    enroll_from_env: bool,
    users: Vec<operations::User>,
    audit_path: Option<std::path::PathBuf>,
    config_versions: BTreeMap<String, String>,
    upgrade_adapters: BTreeMap<String, std::path::PathBuf>,
    #[cfg(feature = "postgres")]
    postgres_env: Option<String>,
    #[cfg(feature = "postgres")]
    postgres_tls: Option<ClientTls>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    tls: Option<ClientTls>,
    node_id: Option<String>,
    effective_from: Option<u64>,
    name: String,
    #[serde(default)]
    group: String,
    url: Option<Url>,
    token_env: Option<String>,
    push_secret_env: Option<String>,
    #[serde(default)]
    managed: bool,
    updater: Option<UpdateEndpoint>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateEndpoint {
    tls: Option<ClientTls>,
    url: Url,
    token_env: String,
}

fn allowed_origin(url: &Url, authenticated: bool) -> bool {
    let local = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    (local || authenticated)
        && (url.scheme() == "https" || local && url.scheme() == "http")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path() == "/"
}

fn valid(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}
fn secret(key: &str) -> Result<String, String> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| "missing or invalid credential environment variable".into())
}
struct Endpoint {
    url: Url,
    client: reqwest::Client,
}

struct Source {
    identity: Option<(String, u64)>,
    updater: Option<(Endpoint, String)>,
    group: String,
    endpoint: Option<Endpoint>,
    token: Option<String>,
    push: Option<String>,
    managed: bool,
    reading: Mutex<Reading>,
}
impl Source {
    #[cfg(any(feature = "postgres", test))]
    fn archive_name(&self, name: &str) -> String {
        self.identity
            .as_ref()
            .map_or_else(|| name.to_owned(), |(id, start)| format!("@{id}/{start}"))
    }
    fn diagnostics(&self, r: &Reading, interval: Duration) -> serde_json::Value {
        serde_json::json!({
            "interval_secs":interval.as_secs(),
            "node_id":self.identity.as_ref().map(|x|&x.0),
            "effective_from":self.identity.as_ref().map(|x|x.1),
            "queue_ms":r.queue_ms,"request_ms":r.request_ms,
            "since_success_ms":r.received.map(|t|t.elapsed().as_millis() as u64),
            "refresh_ms":r.refresh_ms,
            "sample_age_ms":r.metrics().and_then(|m|m.collection).map(|c|c.age_ms)
        })
    }
}

struct ConnectivityHook {
    url: Url,
    client: reqwest::Client,
}

#[async_trait::async_trait]
impl crate::alert::Notifier for ConnectivityHook {
    async fn notify(&self, event: &crate::model::alert::AlertEvent) -> crate::error::Result<()> {
        let body = serde_json::json!({
            "node":event.target, "at":event.last_seen, "error":event.observed,
            "event":event.reason, "incident":event.incident
        });
        if self
            .client
            .post(self.url.clone())
            .json(&body)
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            Ok(())
        } else {
            // The destination can contain a credential. Never log the request URL.
            Err(crate::error::CoreError::Control(
                "connectivity notification failed".into(),
            ))
        }
    }
}

pub struct Server {
    tls: Option<RustlsConfig>,
    offline_webhook: Option<ConnectivityHook>,
    offline_spool_dir: Option<std::path::PathBuf>,
    notifications: Option<Arc<crate::alert::AlertQueue>>,
    polls: Arc<tokio::sync::Semaphore>,
    listen: SocketAddr,
    started_at: SystemTime,
    interval: Duration,
    sources: BTreeMap<String, Source>,
    access: operations::Access,
    events: Mutex<VecDeque<Arc<Event>>>,
    #[cfg(feature = "postgres")]
    database: Option<postgres::Database>,
}
type Fleet = Arc<Server>;
#[derive(Default)]
struct Reading {
    queue_ms: Option<u64>,
    request_ms: Option<u64>,
    refresh_ms: Option<u64>,
    observed: report::Observations,
    last_success: Option<SystemTime>,
    received: Option<Instant>,
    error: Option<&'static str>,
    data: Option<Arc<Overview>>,
    pushed: Option<MetricsReport>,
    history: VecDeque<Sample>,
}
#[derive(Serialize, Deserialize, Clone)]
struct ServiceCounts {
    memory_high_processes: Option<u64>,
    services_total: u64,
    services_running: u64,
    services_pending: u64,
    restarts_total: u64,
    unexpected_exits_total: u64,
    spawn_failures_total: u64,
}
#[derive(Serialize, Deserialize, Clone)]
struct Sample {
    #[serde(skip_serializing_if = "Option::is_none")]
    collection: Option<CollectionStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    services: Option<ServiceCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<crate::model::snapshot::HostMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive_id: Option<i64>,
    at: SystemTime,
    cpu_percent: Option<f32>,
    memory_used_bytes: Option<u64>,
    critical: u64,
    fatal: u64,
}
#[derive(Serialize, Deserialize)]
struct Event<T = &'static str> {
    collection: Option<CollectionStats>,
    node: String,
    at: SystemTime,
    error: Option<T>,
    ready: Option<bool>,
    memory_high_processes: Option<u64>,
    warning: Option<u64>,
    critical: Option<u64>,
    fatal: Option<u64>,
    #[serde(default)]
    services_pending: Option<u64>,
    #[serde(default)]
    unexpected_exits: u64,
    #[serde(default)]
    spawn_failures: u64,
}
struct Health {
    collection: Option<CollectionStats>,
    error: Option<&'static str>,
    ready: Option<bool>,
    memory_high_processes: Option<u64>,
    warning: Option<u64>,
    critical: Option<u64>,
    fatal: Option<u64>,
    pending: Option<u64>,
    exits: Option<u64>,
    failures: Option<u64>,
}
impl Health {
    fn needs_attention(&self) -> bool {
        self.error.is_none()
            && (self.collection.is_some_and(|c| !c.healthy())
                || self.ready == Some(false)
                || [
                    self.memory_high_processes,
                    self.warning,
                    self.critical,
                    self.fatal,
                    self.pending,
                ]
                .into_iter()
                .flatten()
                .any(|n| n > 0))
    }
}

impl Reading {
    fn metrics(&self) -> Option<&MetricsReport> {
        self.pushed
            .as_ref()
            .or_else(|| self.data.as_ref().map(|d| &d.metrics))
    }
    fn state(&self) -> &'static str {
        if self.error.is_some() {
            "offline"
        } else if self.metrics().is_some() {
            "online"
        } else {
            "pending"
        }
    }
    fn health(&self) -> Health {
        let m = self.metrics().filter(|_| self.error.is_none());
        Health {
            collection: m.and_then(|v| v.collection),
            error: self.error,
            ready: self
                .data
                .as_ref()
                .filter(|_| self.error.is_none())
                .map(|d| d.status.ready),
            memory_high_processes: m.map(|m| m.memory_high_processes),
            warning: m.map(|v| v.checks_warning),
            critical: m.map(|v| v.checks_critical),
            fatal: m.map(|v| v.fatal_targets),
            pending: m.map(|v| v.services_pending),
            exits: m.map(|v| v.unexpected_exits_total),
            failures: m.map(|v| v.spawn_failures_total),
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Summary<T = &'static str> {
    diagnostics: Option<serde_json::Value>,
    collection: Option<CollectionStats>,
    #[serde(default)]
    node_ips: Vec<IpAddr>,
    services_pending: Option<u64>,
    unexpected_exits_total: Option<u64>,
    memory_high_processes: Option<u64>,
    warning: Option<u64>,
    needs_attention: Option<bool>,
    managed: bool,
    builtin_updater: bool,
    push: bool,
    group: String,
    agent_version: Option<String>,
    name: String,
    state: T,
    last_success: Option<SystemTime>,
    error: Option<T>,
    ready: Option<bool>,
    targets: Option<usize>,
    disk_max_used_percent: Option<f64>,
    net_rx_bytes_per_sec: Option<f64>,
    net_tx_bytes_per_sec: Option<f64>,
    critical: Option<u64>,
    fatal: Option<u64>,
    cpu_percent: Option<f32>,
    memory_used_bytes: Option<u64>,
    memory_total_bytes: Option<u64>,
}
impl Server {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let mut cfg: Config =
            toml::from_str(text).map_err(|e| format!("invalid server config: {}", e.message()))?;
        let listen = cfg.listen.unwrap_or_else(|| ([127, 0, 0, 1], 9180).into());
        if !listen.ip().is_loopback() && (!cfg.allow_non_loopback || cfg.users.is_empty()) {
            return Err(
                "non-loopback listener requires allow_non_loopback and authenticated users".into(),
            );
        }
        let interval = cfg.interval_secs.unwrap_or(10);
        let limit = cfg.max_concurrent_polls.unwrap_or(32);
        if !(1..=256).contains(&limit) {
            return Err("max_concurrent_polls must be in 1..=256".into());
        }
        // Names and signing keys are provisioned outside the inventory. A node
        // becomes visible only after a first authenticated, fresh report.
        if cfg.enroll_from_env {
            for (key, _) in std::env::vars_os() {
                let Some(key) = key.to_str() else { continue };
                let Some(suffix) = key.strip_prefix("SW_ENROLL_") else {
                    continue;
                };
                let (group, name) = suffix
                    .split_once("__")
                    .ok_or("expected SW_ENROLL_GROUP__NAME")?;
                if !valid(group) {
                    return Err("invalid enrollment group".into());
                }
                cfg.nodes.push(Node {
                    tls: None,
                    node_id: None,
                    effective_from: None,
                    name: name.into(),
                    group: group.into(),
                    url: None,
                    token_env: None,
                    push_secret_env: Some(key.into()),
                    managed: false,
                    updater: None,
                });
            }
        }
        if !(2..=3600).contains(&interval) || cfg.nodes.len() > 256 {
            return Err("expected interval_secs 2..3600 and at most 256 nodes".into());
        }
        #[cfg(feature = "postgres")]
        if cfg.postgres_tls.is_some() && cfg.postgres_env.is_none() {
            return Err("postgres_tls requires postgres_env".into());
        }
        let tls = crate::tls::server_config(
            cfg.tls_cert.as_deref(),
            cfg.tls_key.as_deref(),
            cfg.client_ca_cert.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        // Only share pools without custom trust or identity. Build the system
        // client lazily so a private-CA-only installation needs no public roots.
        let mut system_client = None::<reqwest::Client>;
        let mut endpoint = |url: Url, settings: Option<ClientTls>| -> Result<Endpoint, String> {
            let builder = || {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .no_proxy()
                    .timeout(Duration::from_secs(5.min(interval - 1)))
            };
            let client = match settings {
                Some(settings) => settings.client(&url, builder())?,
                None => {
                    if let Some(client) = &system_client {
                        client.clone()
                    } else {
                        let client=builder().build().map_err(|e|format!("cannot initialize Fleet HTTP client; check the system CA certificate bundle: {e}"))?;
                        system_client = Some(client.clone());
                        client
                    }
                }
            };
            Ok(Endpoint { url, client })
        };
        let access = operations::Access::new(
            cfg.users,
            cfg.audit_path,
            cfg.config_versions,
            cfg.upgrade_adapters,
        )?;
        let mut sources = BTreeMap::<String, Source>::new();
        let mut identities = std::collections::BTreeSet::new();
        for Node {
            tls: node_tls,
            node_id,
            effective_from,
            name,
            group,
            mut url,
            token_env,
            push_secret_env,
            managed,
            updater,
        } in cfg.nodes
        {
            if !valid(&name) || (!group.is_empty() && !valid(&group)) || sources.contains_key(&name)
            {
                return Err("invalid group or duplicate/invalid node".into());
            }
            let identity=match (node_id,effective_from){
                (None,None)=>None,
                (Some(id),Some(start)) if valid(&id) && !group.is_empty() && start>0 &&
                 start<=jiff::Timestamp::now().as_second().max(0) as u64 &&
                 identities.insert(id.clone())=>Some((id,start)),
                _=>return Err("node_id must be unique and requires group and effective_from (UTC epoch seconds, not future)".into())
            };
            let token = token_env.as_deref().map(secret).transpose()?;
            let push = push_secret_env.as_deref().map(secret).transpose()?;
            if let Some(url) = &mut url {
                if push.is_some() || !allowed_origin(url, token.is_some()) {
                    return Err(format!(
                        "{name}: expected HTTPS origin with token or loopback HTTP origin"
                    ));
                }
                url.set_path("/v1/overview");
            } else if push.is_none()
                || node_tls.is_some()
                || token.is_some()
                || sources.values().any(|s| s.push == push)
            {
                return Err(
                    "push nodes require distinct signing secrets and no control token".into(),
                );
            }
            if managed && (name.starts_with('-') || token.is_none() || access.audit.is_none()) {
                return Err("managed nodes require token_env and audited users".into());
            }
            let updater = if let Some(update) = updater {
                if !managed || !allowed_origin(&update.url, true) {
                    return Err(format!(
                        "{name}: updater requires managed node and HTTPS or loopback origin"
                    ));
                }
                let key = secret(&update.token_env)?;
                if Some(&key) == token.as_ref() {
                    return Err("updater requires a distinct credential".into());
                }
                Some((
                    endpoint(update.url, update.tls).map_err(|e| format!("{name} updater: {e}"))?,
                    key,
                ))
            } else {
                None
            };
            let endpoint = url
                .map(|url| endpoint(url, node_tls))
                .transpose()
                .map_err(|e| format!("{name}: {e}"))?;
            sources.insert(
                name,
                Source {
                    identity,
                    group,
                    endpoint,
                    token,
                    push,
                    managed,
                    updater,
                    reading: Mutex::default(),
                },
            );
        }
        access.validate_inventory(&sources)?;
        let offline_webhook = cfg
            .offline_webhook_env
            .as_deref()
            .map(|key| {
                let url = Url::parse(&secret(key)?).map_err(|_| "invalid offline webhook")?;
                let local = matches!(url.host(),Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                    || matches!(url.host(),Some(url::Host::Ipv6(ip)) if ip.is_loopback());
                if !(url.scheme() == "https" || local && url.scheme() == "http")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.fragment().is_some()
                {
                    return Err("expected HTTPS or loopback webhook URL".to_owned());
                }
                Ok(url)
            })
            .transpose()?;
        if cfg.offline_webhook_tls.is_some() && offline_webhook.is_none() {
            return Err("offline_webhook_tls requires offline_webhook_env".into());
        }
        let offline_webhook = offline_webhook
            .map(|url| endpoint(url, cfg.offline_webhook_tls))
            .transpose()?
            .map(|ep| ConnectivityHook {
                url: ep.url,
                client: ep.client,
            });
        if let Some(dir) = &cfg.offline_spool_dir {
            if offline_webhook.is_none() || !dir.is_absolute() {
                return Err(
                    "offline_spool_dir requires an absolute directory and offline_webhook_env"
                        .into(),
                );
            }
            let spool = dir.join("connectivity");
            if access.audit.as_ref().is_some_and(|p| p.starts_with(&spool)) {
                return Err("keep audit_path outside the connectivity spool".into());
            }
        }
        Ok(Self {
            tls,
            offline_spool_dir: cfg.offline_spool_dir,
            offline_webhook,
            notifications: None,
            polls: Arc::new(tokio::sync::Semaphore::new(limit)),
            listen,
            started_at: SystemTime::now(),
            interval: Duration::from_secs(interval),
            sources,
            access,
            events: Mutex::default(),
            #[cfg(feature = "postgres")]
            database: cfg
                .postgres_env
                .as_deref()
                .map(|key| postgres::Database::new(key, cfg.postgres_tls.as_ref()))
                .transpose()?,
        })
    }
    fn visible_source(&self, name: &str, actor: &Actor) -> Option<&Source> {
        self.sources.get(name).filter(|source| {
            actor.allows(source)
                && (source.push.is_none() || source.reading.lock().unwrap().received.is_some())
        })
    }

    pub async fn run(self) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(self.listen).await?;
        self.serve(listener).await
    }
    async fn serve(mut self, listener: tokio::net::TcpListener) -> std::io::Result<()> {
        let tls = self.tls.take();
        let scheme = if tls.is_some() { "https" } else { "http" };
        eprintln!("Fleet dashboard {scheme}://{}", listener.local_addr()?);
        let (app, _workers) = self.start();
        crate::tls::serve(listener, app, tls).await
    }
    pub(crate) fn start(mut self) -> (Router, tokio::task::JoinSet<()>) {
        let mut workers = tokio::task::JoinSet::new();
        if let Some(webhook) = self.offline_webhook.take() {
            let hook = Arc::new(webhook);
            let counters = Arc::new(crate::alert::AlertCounters::default());
            let queue = crate::alert::AlertQueue::new(counters.clone());
            self.notifications = Some(queue.clone());
            let spool = self
                .offline_spool_dir
                .take()
                .map(|root| root.join("connectivity"));
            workers.spawn(async move {
                let (_stop, shutdown) = tokio::sync::watch::channel(false);
                // One immediate attempt; disk retry and expiry use the Agent policy.
                let cfg = crate::config::AlertCfg {
                    retries: 0,
                    ..Default::default()
                };
                crate::alert::run_dispatcher(queue, hook, cfg, counters, shutdown, spool).await;
            });
        }
        let fleet = Arc::new(self);
        #[cfg(feature = "postgres")]
        if let Some(db) = &fleet.database {
            db.start(&mut workers);
        }
        for key in fleet.sources.keys() {
            let name = key.clone();
            let fleet = fleet.clone();
            workers.spawn(async move {
                let source = &fleet.sources[&name];
                let mut ticker = tokio::time::interval(fleet.interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticker.tick().await;
                    if let Some(endpoint) = &source.endpoint {
                        let mut request = endpoint.client.get(endpoint.url.clone());
                        if let Some(token) = &source.token {
                            request = request.bearer_auth(token)
                        }
                        // Share the limit only across pull requests. Push expiry and
                        // operator actions must not queue behind unreachable nodes.
                        let queued = Instant::now();
                        let Ok(permit) = fleet.polls.acquire().await else {
                            break;
                        };
                        let started = Instant::now();
                        let result = fetch(request).await;
                        let elapsed = started.elapsed();
                        drop(permit);
                        let mut r = source.reading.lock().unwrap();
                        r.queue_ms = Some(started.duration_since(queued).as_millis() as u64);
                        r.request_ms = Some(elapsed.as_millis() as u64);
                        let previous = r.health();
                        match result {
                            Ok(data) => {
                                r.data = Some(Arc::new(data));
                                r.error = None;
                            }
                            Err(error) => r.error = Some(error),
                        }
                        fleet.record(&name, &mut r, previous);
                    } else {
                        let mut r = source.reading.lock().unwrap();
                        if r.error.is_none()
                            && r.received
                                .is_some_and(|t| t.elapsed() >= fleet.interval * 3)
                        {
                            let previous = r.health();
                            r.error = Some("heartbeat_timeout");
                            fleet.record(&name, &mut r, previous);
                        }
                    }
                }
            });
        }
        let protected = Router::new()
            .route("/v1/session", get(operations::session))
            .route("/v1/diagnostics", get(operations::diagnostics))
            .route("/v1/report", get(report::snapshot))
            .route("/v1/nodes", get(nodes))
            .route("/v1/nodes/{name}", get(detail))
            .route("/v1/nodes/{name}/history", get(history))
            .route("/v1/events", get(events))
            .route("/v1/actions", post(operations::batch))
            .route("/v1/actions/recent", get(operations::recent))
            .route("/v1/actions/{id}/review", post(operations::review))
            .route("/v1/versions", get(operations::versions))
            .layer(axum::middleware::from_fn_with_state(
                fleet.clone(),
                operations::authenticate,
            ));
        let app = protected
            .route("/", get(async || Html(DASHBOARD)))
            // Serve the same login shell for every valid name. Only the authenticated
            // detail and history endpoints check inventory membership and group scope.
            .route(
                "/nodes/{name}",
                get(async |Path(name): Path<String>| {
                    valid(&name)
                        .then_some(Html(DASHBOARD))
                        .ok_or(StatusCode::NOT_FOUND)
                }),
            )
            .route(
                "/fleet.css",
                get(async || {
                    (
                        [("content-type", "text/css; charset=utf-8")],
                        concat!(
                            include_str!("fleet.css"),
                            "\n",
                            include_str!("timeline.css")
                        ),
                    )
                }),
            )
            .route(
                "/fleet.js",
                get(async || {
                    (
                        [("content-type", "text/javascript; charset=utf-8")],
                        concat!(include_str!("timeline.js"), "\n", include_str!("fleet.js")),
                    )
                }),
            )
            .route("/health", get(async || StatusCode::OK))
            .route(
                "/v1/heartbeat/{name}",
                post(heartbeat).layer(axum::extract::DefaultBodyLimit::max(16384)),
            )
            .with_state(fleet);
        (app, workers)
    }

    fn record(&self, name: &str, r: &mut Reading, previous: Health) {
        let at = SystemTime::now();
        let current = r.health();
        if current.error.is_some() != previous.error.is_some()
            && let Some(queue) = &self.notifications
        {
            use crate::model::alert::{AlertEvent, Category, Severity};
            let offline = current.error.is_some();
            queue.push(AlertEvent {
                incident: AlertEvent::incident_key(name, "connectivity"),
                target: name.into(),
                check: "connectivity".into(),
                first_seen: at,
                last_seen: at,
                occurrences: 1,
                category: if offline {
                    Category::Alert
                } else {
                    Category::Resolve
                },
                severity: Severity::Critical,
                reason: if offline { "offline" } else { "recovered" }.into(),
                observed: current.error.map(str::to_owned),
            });
        }
        let (unexpected_exits, spawn_failures) =
            r.observed
                .record(&previous, &current, r.last_success.is_some());
        let state = |c: Option<CollectionStats>| c.map(|v| (v.unavailable, v.stale));
        if state(previous.collection) != state(current.collection)
            || previous.error != current.error
            || previous.ready != current.ready
            || previous.memory_high_processes != current.memory_high_processes
            || previous.warning != current.warning
            || previous.critical != current.critical
            || previous.fatal != current.fatal
            || previous.pending != current.pending
            || unexpected_exits > 0
            || spawn_failures > 0
        {
            let Health {
                ready,
                warning,
                error,
                critical,
                fatal,
                pending,
                ..
            } = current;
            let mut events = self.events.lock().unwrap();
            if events.len() >= EVENT_CAP {
                events.pop_front();
            }
            events.push_back(Arc::new(Event {
                memory_high_processes: current.memory_high_processes,
                collection: current.collection,
                node: name.into(),
                at,
                ready,
                warning,
                error,
                critical,
                fatal,
                services_pending: pending,
                unexpected_exits,
                spawn_failures,
            }));
        }
        if r.error.is_some() {
            return;
        }
        r.last_success = Some(at);
        r.refresh_ms = r.received.map(|t| t.elapsed().as_millis() as u64);
        r.received = Some(Instant::now());
        let m = r.metrics().unwrap();
        let usable = m.collection.is_none_or(CollectionStats::healthy);
        let sample = Sample {
            collection: m.collection,
            services: Some(ServiceCounts {
                memory_high_processes: Some(m.memory_high_processes),
                services_total: m.services_total,
                services_running: m.services_running,
                services_pending: m.services_pending,
                restarts_total: m.restarts_total,
                unexpected_exits_total: m.unexpected_exits_total,
                spawn_failures_total: m.spawn_failures_total,
            }),
            host: m.host.clone().filter(|_| usable),
            archive_id: None,
            at,
            cpu_percent: r
                .data
                .as_ref()
                .and_then(|d| d.cpu_percent)
                .or_else(|| m.host.as_ref()?.cpu_percent)
                .filter(|_| usable),
            memory_used_bytes: r
                .data
                .as_ref()
                .and_then(|d| d.memory_used_bytes)
                .or_else(|| m.host.as_ref()?.memory_used_bytes)
                .filter(|_| usable),
            critical: m.checks_critical,
            fatal: m.fatal_targets,
        };
        #[cfg(feature = "postgres")]
        if let Some(db) = &self.database {
            db.enqueue(
                &postgres::archive_key(
                    &self.sources[name].group,
                    &self.sources[name].archive_name(name),
                ),
                &sample,
            );
        }
        if r.history.len() >= HISTORY_CAP {
            r.history.pop_front();
        }
        r.history.push_back(sample);
    }
}

async fn heartbeat(
    State(fleet): State<Fleet>,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, StatusCode> {
    use crate::alert::signature::{SIGNATURE_HEADER, signature_hex};
    let node = fleet.sources.get(&name).ok_or(StatusCode::UNAUTHORIZED)?;
    let key = node.push.as_ref().ok_or(StatusCode::UNAUTHORIZED)?;
    let signature = headers
        .get(SIGNATURE_HEADER)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if !crate::control::ct_eq(signature.as_bytes(), signature_hex(key, &body).as_bytes()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let metrics: MetricsReport =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let sampled = metrics
        .last_collect_at
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let now = SystemTime::now();
    let mut r = node.reading.lock().unwrap();
    if now
        .duration_since(sampled)
        .is_ok_and(|d| d > fleet.interval * 3)
        || sampled
            .duration_since(now)
            .is_ok_and(|d| d > Duration::from_secs(30))
        || r.metrics()
            .and_then(|m| m.last_collect_at)
            .is_some_and(|t| t >= sampled)
    {
        return Err(StatusCode::CONFLICT);
    }
    let previous = r.health();
    r.pushed = Some(metrics);
    r.error = None;
    fleet.record(&name, &mut r, previous);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EventsQuery {
    limit: Option<usize>,
}

async fn events(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    axum::extract::Query(query): axum::extract::Query<EventsQuery>,
) -> Result<axum::response::Response, StatusCode> {
    let limit = query.limit.unwrap_or(EVENT_CAP);
    if !(1..=EVENT_CAP).contains(&limit) {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Keep JSON encoding outside the lock that pollers hold during state transitions.
    let recent: Vec<_> = {
        let log = fleet.events.lock().unwrap();
        // Apply scope before the limit. Never lock a reading under the event lock.
        let mut selected: Vec<_> = log
            .iter()
            .rev()
            .filter(|event| {
                fleet
                    .sources
                    .get(&event.node)
                    .is_some_and(|source| actor.allows(source))
            })
            .take(limit)
            .cloned()
            .collect();
        selected.reverse();
        selected
    };
    Ok(Json(recent.iter().map(Arc::as_ref).collect::<Vec<_>>()).into_response())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct HistoryQuery {
    before_id: Option<i64>,
    limit: Option<usize>,
}
async fn history(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    Path(name): Path<String>,
    axum::extract::Query(query): axum::extract::Query<HistoryQuery>,
) -> Result<Json<Vec<Sample>>, StatusCode> {
    let source = fleet
        .visible_source(&name, &actor)
        .ok_or(StatusCode::NOT_FOUND)?;
    let limit = query.limit.unwrap_or(HISTORY_CAP);
    if !(1..=HISTORY_CAP).contains(&limit) {
        return Err(StatusCode::BAD_REQUEST);
    }
    #[cfg(feature = "postgres")]
    if let Some(db) = &fleet.database {
        return db
            .history(
                &source.archive_name(&name),
                &source.group,
                source.identity.is_none() && !actor.scoped(),
                query.before_id,
                limit,
            )
            .await
            .map(Json)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE);
    }
    if query.before_id.is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let reading = source.reading.lock().unwrap();
    let history = &reading.history;
    let samples = history
        .range(history.len().saturating_sub(limit)..)
        .cloned()
        .collect();
    Ok(Json(samples))
}
async fn fetch(request: reqwest::RequestBuilder) -> Result<Overview, &'static str> {
    const MAX_BYTES: usize = 1024 * 1024;
    let mut response = request.send().await.map_err(|err| {
        if crate::tls::handshake_failed(&err) {
            "tls_error"
        } else {
            "unreachable"
        }
    })?;
    match response.status().as_u16() {
        200 => (),
        401 | 403 => return Err("unauthorized"),
        404 => return Err("unsupported"),
        _ => return Err("http_error"),
    }
    let length = response.content_length().unwrap_or_default();
    if length > MAX_BYTES as u64 {
        return Err("oversized");
    }
    let mut body = Vec::with_capacity(length as usize);
    while let Some(chunk) = response.chunk().await.map_err(|_| "incomplete")? {
        if chunk.len() > MAX_BYTES - body.len() {
            return Err("oversized");
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "invalid_report")
}

#[derive(Default, Deserialize)]
struct NodesQuery {
    ip: Option<IpAddr>,
}

async fn nodes(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    axum::extract::Query(query): axum::extract::Query<NodesQuery>,
) -> Json<Vec<Summary>> {
    Json(
        fleet
            .sources
            .iter()
            .filter_map(|(name, rx)| {
                if !actor.allows(rx) {
                    return None;
                }
                let r = rx.reading.lock().unwrap();
                if rx.push.is_some() && r.received.is_none() {
                    return None;
                }
                let data = r.data.as_ref();
                let ips = r.metrics().map_or(&[][..], |m| m.node_ips.as_slice());
                if query.ip.is_some_and(|ip| !ips.contains(&ip.to_canonical())) {
                    return None;
                }
                let collection = r.metrics().and_then(|m| m.collection);
                let usable = collection.is_none_or(CollectionStats::healthy);
                let host = r.metrics().and_then(|m| m.host.as_ref()).filter(|_| usable);
                Some(Summary {
                    diagnostics: Some(rx.diagnostics(&r, fleet.interval)),
                    collection,
                    disk_max_used_percent: host.and_then(|h| h.disk_max_used_percent),
                    net_rx_bytes_per_sec: host.and_then(|h| h.net_rx_bytes_per_sec),
                    net_tx_bytes_per_sec: host.and_then(|h| h.net_tx_bytes_per_sec),
                    node_ips: ips.to_vec(),
                    memory_high_processes: r.metrics().map(|m| m.memory_high_processes),
                    warning: r.metrics().map(|m| m.checks_warning),
                    needs_attention: Some(r.health().needs_attention()),
                    services_pending: r.metrics().map(|m| m.services_pending),
                    unexpected_exits_total: r.metrics().map(|m| m.unexpected_exits_total),
                    managed: rx.managed,
                    builtin_updater: rx.updater.is_some(),
                    push: rx.push.is_some(),
                    name: name.clone(),
                    group: rx.group.clone(),
                    agent_version: data.and_then(|d| d.agent_version.clone()),
                    state: r.state(),
                    error: r.error,
                    last_success: r.last_success,
                    ready: data.map(|d| d.status.ready),
                    targets: data
                        .map(|d| d.status.targets.len())
                        .or_else(|| r.pushed.as_ref().map(|m| m.targets_total as usize)),
                    critical: r.metrics().map(|m| m.checks_critical),
                    fatal: r.metrics().map(|m| m.fatal_targets),
                    cpu_percent: data
                        .and_then(|d| d.cpu_percent)
                        .or_else(|| host?.cpu_percent)
                        .filter(|_| usable),
                    memory_used_bytes: data
                        .and_then(|d| d.memory_used_bytes)
                        .or_else(|| host?.memory_used_bytes)
                        .filter(|_| usable),
                    memory_total_bytes: data
                        .and_then(|d| d.memory_total_bytes)
                        .or_else(|| host?.memory_total_bytes)
                        .filter(|_| usable),
                })
            })
            .collect(),
    )
}

async fn detail(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    Path(name): Path<String>,
) -> axum::response::Response {
    let Some(rx) = fleet.visible_source(&name, &actor) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (last_success, error, data, pushed, diagnostics) = {
        let r = rx.reading.lock().unwrap();
        (
            r.last_success,
            r.error,
            r.data.clone(),
            r.pushed.clone(),
            rx.diagnostics(&r, fleet.interval),
        )
    };
    #[derive(Serialize)]
    struct Detail<'a> {
        diagnostics: serde_json::Value,
        interval_secs: u64,
        pushed: Option<MetricsReport>,
        last_success: Option<SystemTime>,
        error: Option<&'static str>,
        overview: Option<&'a Overview>,
    }
    Json(Detail {
        diagnostics,
        interval_secs: fleet.interval.as_secs(),
        pushed,
        last_success,
        error,
        overview: data.as_deref(),
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn dashboard_assets_and_anonymous_read_only_session() {
        let (app, _workers) = Server::from_toml("").unwrap().start();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        for (path, mime, marker) in [
            ("/", "text/html", "/fleet.js"),
            ("/fleet.js", "text/javascript", "/v1/"),
            ("/fleet.css", "text/css", "@media"),
        ] {
            let response = client.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert!(
                response.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with(mime)
            );
            assert!(response.text().await.unwrap().contains(marker));
        }
        let session = client
            .get(format!("{base}/v1/session"))
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(session, serde_json::json!({"name":null,"role":"viewer"}));
        let response = client
            .post(format!("{base}/v1/actions"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
    use super::*;

    #[tokio::test]
    async fn node_bookmarks_serve_only_the_shell_and_keep_viewer_scope() {
        let (app, _workers) = Server::from_toml(
            r#"
            [[users]]
            name = "reader"
            role = "viewer"
            token_env = "CARGO_PKG_VERSION"
            groups = ["east"]
            [[nodes]]
            name = "web-01.local"
            group = "east"
            url = "http://127.0.0.1:1"
            [[nodes]]
            name = "private-02"
            group = "west"
            url = "http://127.0.0.1:1"
            "#,
        )
        .unwrap()
        .start();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let shell = client
            .get(&base)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        for (name, status) in [("web-01.local", 200), ("private-02", 404), ("unknown", 404)] {
            let url = format!("{base}/nodes/{name}");
            let page = client.get(&url).send().await.unwrap();
            assert_eq!(page.status(), 200);
            assert_eq!(page.text().await.unwrap(), shell);
            assert!(!shell.contains(name));
            assert_eq!(client.post(&url).send().await.unwrap().status(), 405);
            for suffix in ["", "/history"] {
                let request = || client.get(format!("{base}/v1/nodes/{name}{suffix}"));
                assert_eq!(request().send().await.unwrap().status(), 401);
                let response = request()
                    .bearer_auth(env!("CARGO_PKG_VERSION"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), status);
                assert_eq!(response.headers()["cache-control"], "no-store");
            }
        }
        for path in ["a%2Fb", "a/history", "invalid%20name"] {
            let response = client
                .get(format!("{base}/nodes/{path}"))
                .bearer_auth(env!("CARGO_PKG_VERSION"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 404);
        }
    }

    #[test]
    fn standalone_and_source_validation() {
        let configured = "[[nodes]]\nname='east-1'\ngroup='east'\nurl='http://127.0.0.1'\nnode_id='host1'\neffective_from=1000";
        let s = Server::from_toml(configured).unwrap();
        assert_eq!(s.sources["east-1"].archive_name("east-1"), "@host1/1000");
        assert!(
            Server::from_toml(&format!(
                "{configured}\n{}",
                configured.replace("east-1", "east-2")
            ))
            .is_err()
        );
        assert!(Server::from_toml(&configured.replace("effective_from=1000", "")).is_err());
        assert!(Server::from_toml("").unwrap().sources.is_empty());
        for invalid in [
            "listen='0.0.0.0:9180'",
            "listen='0.0.0.0:9180'\nallow_non_loopback=true",
            "interval_secs=0",
            "max_concurrent_polls=0",
            "max_concurrent_polls=257",
            "offline_spool_dir='relative'",
            "offline_spool_dir='/tmp'",
            "node=[]",
            "[[nodes]]\nname='a'\nurl='http://example.org'",
            "[[nodes]]\nname='a'\nurl='https://example.org'",
            "[[nodes]]\nname='a'\nurl='http://127.0.0.1?secret=x'",
            "[[nodes]]\nname='a'\nurl='http://127.0.0.1'\n[[nodes]]\nname='a'\nurl='http://127.0.0.2'",
        ] {
            assert!(Server::from_toml(invalid).is_err());
        }
    }

    #[cfg(feature = "collect-sysinfo")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "manual loopback capacity matrix, about two minutes"]
    async fn fleet_capacity_matrix() {
        use sysinfo::{ProcessesToUpdate, System};
        let mut system = System::new().unwrap();
        let pid = sysinfo::get_current_pid().unwrap();
        let mut agents = tokio::task::JoinSet::new();
        let mut addresses = vec![];
        for slow in [false, true] {
            let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            addresses.push(socket.local_addr().unwrap());
            let app=Router::new().route("/v1/overview",get(async move ||{
                if slow {tokio::time::sleep(Duration::from_secs(3)).await;}
                Json(serde_json::json!({"status":{"started_at":SystemTime::now(),"ready":true,"targets":[]},"metrics":{},
                    "sampled_at":SystemTime::now(),"disks":[],"networks":[],"temperatures":[],"fans":[],"voltages":[],"processes":[],"degradations":[]}))
            }));
            agents.spawn(async move { axum::serve(socket, app).await.unwrap() });
        }
        for n in [32usize, 128, 256] {
            for percent in [0usize, 10, 50] {
                let slow = (n * percent + 50) / 100;
                let mut cfg = "interval_secs=2\n".to_owned();
                for i in 0..n {
                    cfg.push_str(&format!(
                        "[[nodes]]\nname='n{i:03}'\nurl='http://{}'\n",
                        addresses[usize::from(i < slow)]
                    ));
                }
                let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}/v1/nodes", socket.local_addr().unwrap());
                let server = Server::from_toml(&cfg).unwrap();
                let polls = server.polls.clone();
                let mut runners = tokio::task::JoinSet::new();
                runners.spawn(server.serve(socket));
                let client = reqwest::Client::builder().no_proxy().build().unwrap();
                let mut times = vec![];
                let mut previous = BTreeMap::new();
                let (mut peak, mut rss) = (0, 0);
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(13) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    peak = peak.max(32 - polls.available_permits());
                    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), false);
                    rss = rss.max(system.process(pid).unwrap().memory());
                    let rows = client
                        .get(&url)
                        .send()
                        .await
                        .unwrap()
                        .json::<Vec<Summary<String>>>()
                        .await
                        .unwrap();
                    for row in rows {
                        if let Some(t) = row.last_success
                            && let Some(old) = previous.insert(row.name, t)
                            && old != t
                        {
                            times.push(t.duration_since(old).unwrap().as_millis());
                        }
                    }
                }
                runners.shutdown().await;
                assert_eq!(previous.len(), n - slow);
                times.sort_unstable();
                let p = |k: usize| times[(k * times.len()).div_ceil(100) - 1];
                println!(
                    "nodes={n} slow={slow} intervals={} p95_ms={} p99_ms={} sampled_peak={peak} rss_bytes={rss}",
                    times.len(),
                    p(95),
                    p(99)
                );
            }
        }
    }
    #[tokio::test]
    async fn pull_workers_share_a_concurrency_limit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let app = Router::new().route(
            "/v1/overview",
            axum::routing::get({
                let peak = peak.clone();
                move || {
                    let (active, peak, tx) = (active.clone(), peak.clone(), tx.clone());
                    async move {
                        peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        active.fetch_sub(1, Ordering::SeqCst);
                        tx.send(()).await.unwrap();
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                }
            }),
        );
        let worker = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut config = String::from("max_concurrent_polls=2\n");
        for i in 0..4 {
            config.push_str(&format!("[[nodes]]\nname='n{i}'\nurl='http://{addr}'\n"));
        }
        let (_router, _workers) = Server::from_toml(&config).unwrap().start();
        for _ in 0..4 {
            tokio::time::timeout(Duration::from_secs(4), rx.recv())
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        worker.abort();
    }

    #[tokio::test]
    async fn offline_alert_replays_after_a_failed_delivery_and_server_restart() {
        let dir = std::env::temp_dir().join(format!(
            "sw-offline-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let app = Router::new().route(
            "/notify",
            post(async move |Json(value): Json<serde_json::Value>| {
                let offline = value["node"] == "dead";
                tx.send(value).await.unwrap();
                if offline {
                    StatusCode::BAD_GATEWAY
                } else {
                    StatusCode::OK
                }
            }),
        );
        let hook = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let config = format!(
            "offline_webhook_env='CARGO_PKG_REPOSITORY'\noffline_spool_dir={}\n",
            toml::Value::String(dir.to_string_lossy().into_owned())
        );
        let mut first = Server::from_toml(&format!(
            "{config}[[nodes]]\nname='dead'\nurl='http://{address}'"
        ))
        .unwrap();
        first.offline_webhook.as_mut().unwrap().url =
            format!("http://{address}/notify").parse().unwrap();
        let (_app, mut workers) = first.start();
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event["event"], "offline");
        let file = dir
            .join("connectivity")
            .join(crate::alert::spool::SPOOL_FILE);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::read_to_string(&file).is_ok_and(|s| s.ends_with('\n')) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        workers.shutdown().await;
        hook.abort();
        let success = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (tx, mut received) = tokio::sync::mpsc::channel(1);
        let mut second = Server::from_toml(&config).unwrap();
        second.offline_webhook.as_mut().unwrap().url =
            format!("http://{}/notify", success.local_addr().unwrap())
                .parse()
                .unwrap();
        tokio::spawn(async move {
            let app = Router::new().route(
                "/notify",
                post(async move |Json(v): Json<serde_json::Value>| {
                    tx.send(v).await.unwrap();
                    StatusCode::NO_CONTENT
                }),
            );
            axum::serve(success, app).await.unwrap();
        });
        let (_app, mut workers) = second.start();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), received.recv())
                .await
                .unwrap()
                .unwrap(),
            event
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while file.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
        })
        .await
        .unwrap();
        workers.shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn connectivity_alerts_fire_only_on_edges() {
        let mut server = Server::from_toml("").unwrap();
        let queue = crate::alert::AlertQueue::new(Default::default());
        server.notifications = Some(queue.clone());
        let mut r = Reading {
            pushed: Some(MetricsReport::default()),
            ..Default::default()
        };
        for error in [
            None,
            Some("timeout"),
            Some("timeout"),
            Some("unreachable"),
            None,
            None,
        ] {
            let old = r.health();
            r.error = error;
            server.record("node", &mut r, old);
        }
        assert_eq!(queue.len(), 2);
        let (_stop, rx) = tokio::sync::watch::channel(true);
        assert_eq!(
            queue.clone().pop(rx.clone()).await.unwrap().reason,
            "offline"
        );
        assert_eq!(queue.clone().pop(rx).await.unwrap().reason, "recovered");
        assert!(queue.is_empty());
        assert!(r.refresh_ms.is_some());
    }

    #[tokio::test]
    async fn stale_data_is_online_but_not_a_new_host_sample() {
        let server = Server::from_toml("max_concurrent_polls=3").unwrap();
        assert_eq!(server.polls.available_permits(), 3);
        let mut r = Reading::default();
        for stale in [false, true, true, false] {
            let previous = r.health();
            r.pushed = Some(MetricsReport {
                collection: Some(CollectionStats {
                    stale,
                    unavailable: false,
                    age_ms: if stale { 3000 } else { 12 },
                    duration_ms: 3,
                    interval_ms: 1000,
                }),
                host: Some(crate::model::snapshot::HostMetrics {
                    cpu_percent: Some(73.),
                    ..Default::default()
                }),
                checks_critical: 0,
                services_running: 1,
                ..Default::default()
            });
            server.record("local", &mut r, previous);
            assert_eq!(r.state(), "online");
            assert_eq!(r.health().needs_attention(), stale);
            let s = r.history.back().unwrap();
            assert_eq!(s.host.is_none(), stale);
            assert_eq!(s.cpu_percent.is_none(), stale);
            assert_eq!(s.services.as_ref().unwrap().services_running, 1);
        }
        assert_eq!(server.events.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn spawn_failure_alone_emits_one_event_and_survives_history() {
        let server = Server::from_toml("").unwrap();
        let mut r = Reading::default();
        for count in [7, 9, 9, 1] {
            let prev = r.health();
            r.pushed = Some(MetricsReport {
                spawn_failures_total: count,
                ..Default::default()
            });
            server.record("edge", &mut r, prev);
        }
        let events = server.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].spawn_failures, 2);
        assert_eq!(
            r.history[1].services.as_ref().unwrap().spawn_failures_total,
            9
        );
    }

    #[tokio::test]
    async fn events_include_recovered_exits_without_repeating_old_counts() {
        let server = Server::from_toml("").unwrap();
        let mut r = Reading::default();
        for (exits, pending) in [(4, 0), (5, 0), (5, 0), (0, 0), (0, 1), (0, 0)] {
            let prev = r.health();
            r.pushed = Some(MetricsReport {
                unexpected_exits_total: exits,
                services_pending: pending,
                ..Default::default()
            });
            server.record("edge", &mut r, prev);
        }
        let events = server.events.lock().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].unexpected_exits, 0);
        assert_eq!(events[1].unexpected_exits, 1);
        assert_eq!(events[2].services_pending, Some(1));
        assert_eq!(events[3].services_pending, Some(0));
    }

    #[tokio::test]
    async fn limits_keep_newest_entries_in_order_after_ring_wrap() {
        let mut server = Server::from_toml("").unwrap();
        let mut reading = Reading {
            pushed: Some(MetricsReport::default()),
            ..Default::default()
        };
        let count = EVENT_CAP as u64 + 7;
        for i in 0..count {
            let previous = reading.health();
            reading.pushed.as_mut().unwrap().checks_critical = i;
            server.record("edge", &mut reading, previous);
        }
        server.sources.insert(
            "edge".into(),
            Source {
                identity: None,
                group: String::new(),
                managed: false,
                updater: None,
                endpoint: None,
                token: None,
                push: Some("edge-key".into()),
                reading: Mutex::new(reading),
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let task = tokio::spawn(server.serve(listener));
        let client = reqwest::Client::new();
        for (path, cap) in [("events", EVENT_CAP), ("nodes/edge/history", HISTORY_CAP)] {
            for limit in [0, cap + 1] {
                let response = client
                    .get(format!("{base}/{path}?limit={limit}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            }
            for (query, expected) in [("", cap), ("?limit=2", 2)] {
                let rows: Vec<serde_json::Value> = client
                    .get(format!("{base}/{path}{query}"))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                assert_eq!(rows.len(), expected);
                assert_eq!(rows[0]["critical"], count - expected as u64);
                assert_eq!(rows[expected - 1]["critical"], count - 1);
            }
        }
        task.abort();
    }

    #[tokio::test]
    async fn failures_are_classified_and_body_is_bounded() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/big", get(async || vec![0u8; 1024 * 1024 + 1]))
            .route("/bad", get(async || "{}"))
            .route("/private", get(async || StatusCode::UNAUTHORIZED));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        for (path, error) in [
            ("big", "oversized"),
            ("bad", "invalid_report"),
            ("private", "unauthorized"),
            ("old", "unsupported"),
        ] {
            assert_eq!(
                fetch(client.get(format!("{url}/{path}"))).await.err(),
                Some(error)
            );
        }
    }
}

#[cfg(test)]
mod heartbeat_tests {
    use super::*;
    #[tokio::test]
    async fn signed_heartbeat_tracks_state_and_rejects_replay() {
        use crate::alert::signature::{SIGNATURE_HEADER, signature_hex};
        let mut server = Server::from_toml("interval_secs=2").unwrap();
        server.sources.insert(
            "edge".into(),
            Source {
                identity: None,
                group: "east".into(),
                managed: false,
                updater: None,
                endpoint: None,
                token: None,
                push: Some("edge-key".into()),
                reading: Mutex::default(),
            },
        );
        let fleet = Arc::new(server);
        let send = |key: &str, t: SystemTime, n: u64| {
            let body = serde_json::to_vec(&MetricsReport {
                last_collect_at: Some(t),
                host: Some(crate::model::snapshot::HostMetrics {
                    sampled_at: Some(t),
                    cpu_percent: Some(15.),
                    net_rx_bytes_per_sec: Some(22.),
                    disk_max_used_percent: Some(73.),
                    ..Default::default()
                }),
                node_ips: vec!["2001:db8::12".parse().unwrap()],
                checks_critical: n,
                ..Default::default()
            })
            .unwrap();
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(SIGNATURE_HEADER, signature_hex(key, &body).parse().unwrap());
            heartbeat(
                State(fleet.clone()),
                Path("edge".into()),
                headers,
                body.into(),
            )
        };
        let now = SystemTime::now();
        assert_eq!(send("wrong", now, 0).await, Err(StatusCode::UNAUTHORIZED));
        assert_eq!(
            send("edge-key", now - Duration::from_secs(20), 0).await,
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(send("edge-key", now, 1).await, Ok(StatusCode::NO_CONTENT));
        assert_eq!(send("edge-key", now, 0).await, Err(StatusCode::CONFLICT));
        assert_eq!(
            send("edge-key", now + Duration::from_secs(1), 0).await,
            Ok(StatusCode::NO_CONTENT)
        );
        let list = nodes(
            State(fleet.clone()),
            Extension(Actor::local_viewer()),
            axum::extract::Query(NodesQuery::default()),
        )
        .await
        .0;
        assert_eq!(list[0].node_ips[0].to_string(), "2001:db8::12");
        assert_eq!(list[0].group, "east");
        assert_eq!(list[0].state, "online");
        assert_eq!(fleet.events.lock().unwrap().len(), 2);
        let samples = history(
            State(fleet),
            Extension(Actor::local_viewer()),
            Path("edge".into()),
            axum::extract::Query(HistoryQuery::default()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].critical, 1);
        assert_eq!(list[0].cpu_percent, Some(15.));
        assert_eq!(list[0].disk_max_used_percent, Some(73.));
        assert_eq!(list[0].net_rx_bytes_per_sec, Some(22.));
        assert_eq!(list[0].net_tx_bytes_per_sec, None);
        assert_eq!(samples[0].cpu_percent, Some(15.));
        let mut json = serde_json::to_value(&samples[0]).unwrap();
        let restored: Sample = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(restored.host.unwrap().net_rx_bytes_per_sec, Some(22.));
        json.as_object_mut().unwrap().remove("host");
        json.as_object_mut().unwrap().remove("services");
        assert!(
            serde_json::from_value::<Sample>(json)
                .unwrap()
                .host
                .is_none()
        );
    }
}
