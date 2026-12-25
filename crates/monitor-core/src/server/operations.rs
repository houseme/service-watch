//! Named users, opt-in administrative actions and durable intent records.
use super::*;
use axum::{Extension, extract::Request, middleware::Next, response::Response};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Role {
    Viewer,
    Operator,
    Admin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct User {
    name: String,
    token_env: String,
    role: Role,
    groups: Option<Vec<String>>,
}
#[derive(Clone, Serialize)]
pub(super) struct Actor {
    name: Option<String>,
    role: Role,
    #[serde(skip_serializing_if = "Option::is_none")]
    groups: Option<BTreeSet<String>>,
}

impl Actor {
    pub(super) fn local_viewer() -> Self {
        Self {
            name: None,
            role: Role::Viewer,
            groups: None,
        }
    }

    pub(super) fn allows(&self, source: &Source) -> bool {
        self.groups
            .as_ref()
            .is_none_or(|groups| groups.contains(&source.group))
    }

    pub(super) fn scoped(&self) -> bool {
        self.groups.is_some()
    }
}

pub(super) struct Access {
    users: Vec<(String, Actor)>,
    pub(super) audit: Option<PathBuf>,
    configs: BTreeMap<String, String>,
    upgrades: BTreeMap<String, PathBuf>,
    busy: tokio::sync::Mutex<()>,
}
impl Access {
    pub(super) fn validate_inventory(
        &self,
        sources: &BTreeMap<String, Source>,
    ) -> Result<(), String> {
        let groups: BTreeSet<_> = sources.values().map(|s| s.group.as_str()).collect();
        for (_, actor) in &self.users {
            if let Some(scope) = &actor.groups
                && scope.iter().any(|g| !groups.contains(g.as_str()))
            {
                return Err("user references an unknown node group".into());
            }
        }
        if sources.values().any(|s| {
            s.managed
                && !self
                    .users
                    .iter()
                    .any(|(_, a)| a.role != Role::Viewer && a.allows(s))
        }) {
            return Err("each managed node needs an authorized operator or admin".into());
        }
        Ok(())
    }

    pub(super) fn new(
        users: Vec<User>,
        audit: Option<PathBuf>,
        configs: BTreeMap<String, String>,
        upgrades: BTreeMap<String, PathBuf>,
    ) -> Result<Self, String> {
        let mut accounts = Vec::<(String, Actor)>::new();
        for User {
            name,
            token_env,
            role,
            groups,
        } in users
        {
            let token = secret(&token_env)?;
            if !valid(&name)
                || accounts
                    .iter()
                    .any(|(k, a)| k == &token || a.name.as_ref() == Some(&name))
            {
                return Err("invalid or duplicate user/token".into());
            }
            let groups = groups
                .map(|values| {
                    let count = values.len();
                    let allowed: BTreeSet<_> = values.into_iter().collect();
                    if count == 0
                        || count > 256
                        || allowed.len() != count
                        || allowed.iter().any(|g| !valid(g))
                    {
                        return Err("groups must contain distinct, nonempty group names");
                    }
                    Ok(allowed)
                })
                .transpose()?;
            accounts.push((
                token,
                Actor {
                    name: Some(name),
                    role,
                    groups,
                },
            ));
        }
        if accounts.iter().any(|(_, a)| a.role != Role::Viewer) && audit.is_none() {
            return Err("operator/admin requires audit_path".into());
        }
        if configs
            .iter()
            .any(|(v, path)| !valid(v) || path.trim().is_empty())
            || upgrades
                .iter()
                .any(|(v, path)| !valid(v) || v.starts_with('-') || !path.is_absolute())
        {
            return Err("invalid version mapping".into());
        }
        Ok(Self {
            users: accounts,
            audit,
            configs,
            upgrades,
            busy: tokio::sync::Mutex::new(()),
        })
    }
}

pub(super) async fn authenticate(
    State(fleet): State<Fleet>,
    mut req: Request,
    next: Next,
) -> Response {
    let users = &fleet.access.users;
    let actor = if users.is_empty() {
        Actor::local_viewer()
    } else {
        let header = req
            .headers()
            .get("authorization")
            .and_then(|h| h.to_str().ok());
        let Some((_, actor)) = users
            .iter()
            .find(|(key, _)| crate::control::authorize(Some(key), header))
        else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        actor.clone()
    };
    if actor.role == Role::Viewer
        && req.method() == axum::http::Method::POST
        && (!users.is_empty() || req.uri().path() == "/v1/actions")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    req.extensions_mut().insert(actor);
    let mut resp = next.run(req).await;
    resp.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    resp
}
pub(super) async fn diagnostics(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if actor.role != Role::Admin || actor.scoped() {
        return Err(StatusCode::FORBIDDEN);
    }
    #[cfg(feature = "postgres")]
    let archive = fleet.database.as_ref().map(|db| db.diagnostics());
    #[cfg(not(feature = "postgres"))]
    let archive = Option::<serde_json::Value>::None;
    let notifications=fleet.notifications.as_ref().map(|queue|{
        let m=queue.counters().to_metrics();
        serde_json::json!({"queued":m.alerts_queued,"queue_oldest_age_secs":m.alerts_oldest_age_secs,"sent":m.alerts_sent,"failed":m.alert_delivery_failures,
          "dropped":m.alerts_dropped,"pending":m.spool_pending,"oldest_age_secs":m.spool_oldest_age_secs,
          "expired":m.spool_expired_total,"write_errors":m.spool_write_failures_total,"unavailable":m.spool_unavailable})
    });
    Ok(Json(
        serde_json::json!({"archive":archive,"notifications":notifications,
        "poll_permits_available":fleet.polls.available_permits(),"interval_secs":fleet.interval.as_secs()}),
    ))
}

pub(super) async fn session(Extension(actor): Extension<Actor>) -> Json<Actor> {
    Json(actor)
}

pub(super) async fn versions(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
) -> Json<serde_json::Value> {
    if actor.scoped() && actor.role != Role::Admin {
        return Json(serde_json::json!({"config":[], "agent":[]}));
    }
    Json(
        serde_json::json!({"config":fleet.access.configs.keys().collect::<Vec<_>>(),"agent":fleet.access.upgrades.keys().collect::<Vec<_>>() }),
    )
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Check,
    Restart,
    Reset,
    Deploy,
    Upgrade,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    nodes: Vec<String>,
    action: Action,
    target: Option<String>,
    version: Option<String>,
}

async fn audit(path: PathBuf, record: serde_json::Value) -> Result<(), StatusCode> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::{Read, Seek, SeekFrom, Write};
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .read(true)
            .create(true)
            .open(path)?;
        if file.metadata()?.len() != 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
            }
        }
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        file.write_all(&line)?;
        file.sync_data()
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

fn stable(s: &str) -> bool {
    semver::Version::parse(s).is_ok_and(|v| v.pre.is_empty() && v.build.is_empty())
}
fn observed(source: &Source) -> serde_json::Value {
    let reading = source.reading.lock().unwrap();
    serde_json::json!({"last_success":reading.last_success,"state":reading.state(),"ready":reading.health().ready,
        "version":reading.data.as_ref().and_then(|d|d.agent_version.as_ref())})
}

#[derive(Serialize)]
pub(super) struct BatchReview {
    batch_id: String,
    actor: String,
    intent: Batch,
    results: BTreeMap<String, serde_json::Value>,
}

// The audit file is the restart-safe source. Never infer success from a missing
// line. Scope checks cover both the original inventory and its current mapping.
async fn read_batches(
    fleet: &Server,
    actor: &Actor,
) -> Result<(bool, Vec<BatchReview>), StatusCode> {
    use std::io::{Read, Seek, SeekFrom};
    if actor.role == Role::Viewer {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = fleet.access.audit.clone().ok_or(StatusCode::FORBIDDEN)?;
    let (mut truncated, bytes) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        let mut f = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, vec![])),
            Err(e) => return Err(e),
        };
        let end = f.metadata()?.len();
        let start = end.saturating_sub(4 * 1024 * 1024);
        f.seek(SeekFrom::Start(start))?;
        let mut data = Vec::new();
        f.take(end - start).read_to_end(&mut data)?;
        Ok((start > 0, data))
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut batches = VecDeque::<BatchReview>::new();
    for line in bytes.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
            truncated = true;
            continue;
        };
        let Some(id) = v["batch_id"].as_str() else {
            continue;
        };
        if let Some(intent) = v.get("intent") {
            let Ok(intent) = serde_json::from_value::<Batch>(intent.clone()) else {
                truncated = true;
                continue;
            };
            let owner = v["actor"].as_str().unwrap_or_default();
            if (actor.role != Role::Admin && actor.name.as_deref() != Some(owner))
                || !intent.nodes.iter().all(|name| {
                    fleet.sources.get(name).is_some_and(|s| {
                        s.managed
                            && actor.allows(s)
                            && v["inventory"][name] == serde_json::json!([s.group, s.identity])
                    })
                })
            {
                continue;
            }
            if batches.len() >= 64 {
                truncated = true;
                batches.pop_front();
            }
            let results = intent
                .nodes
                .iter()
                .map(|n| (n.clone(), serde_json::json!({"result":"unknown","actor":owner,"batch_id":id,"node":n,"operation_id":v["operations"][n]})))
                .collect();
            batches.push_back(BatchReview {
                batch_id: id.into(),
                actor: owner.into(),
                intent,
                results,
            });
        } else if let Some(node) = v["node"].as_str()
            && let Some(result) = batches
                .iter_mut()
                .rev()
                .find(|b| b.batch_id == id)
                .and_then(|b| b.results.get_mut(node))
        {
            *result = v;
        }
    }
    Ok((truncated, batches.into_iter().rev().collect()))
}

pub(super) async fn recent(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let (truncated, batches) = read_batches(&fleet, &actor).await?;
    Ok(Json(
        serde_json::json!({"truncated":truncated,"batches":batches}),
    ))
}

pub(super) async fn review(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> Result<Json<BatchReview>, StatusCode> {
    let _permit = fleet
        .access
        .busy
        .try_lock()
        .map_err(|_| StatusCode::CONFLICT)?;
    let mut batch = read_batches(&fleet, &actor)
        .await?
        .1
        .into_iter()
        .find(|b| b.batch_id == id)
        .ok_or(StatusCode::NOT_FOUND)?;
    for (name, result) in &mut batch.results {
        if !matches!(
            result["result"].as_str(),
            Some("running" | "queued" | "unknown")
        ) {
            continue;
        }
        let Some(op) = result["operation_id"].as_str().map(str::to_owned) else {
            continue;
        };
        if !valid(&op) {
            continue;
        }
        let source = &fleet.sources[name];
        let endpoint = source.endpoint.as_ref().ok_or(StatusCode::FORBIDDEN)?;
        let mut url = endpoint.url.clone();
        url.set_path(&format!("/v1/operations/{op}"));
        let response = endpoint
            .client
            .get(url)
            .bearer_auth(source.token.as_ref().ok_or(StatusCode::FORBIDDEN)?)
            .send()
            .await;
        let receipt = match response {
            Ok(r) if r.status().is_success() && r.content_length().is_some_and(|n| n <= 16384) => {
                r.json::<serde_json::Value>().await.ok()
            }
            _ => None,
        };
        let mut status = "unknown";
        let action = match batch.intent.action {
            Action::Check => "check",
            Action::Reset => "reset",
            Action::Restart => "restart",
            Action::Deploy => "reload",
            Action::Upgrade => continue,
        };
        if let Some(r) = receipt.filter(|r| {
            r["id"] == op
                && r["action"] == action
                && r["target"].as_str() == batch.intent.target.as_deref()
        }) {
            status = match r["state"].as_str() {
                Some("completed") => "completed",
                Some("rejected") => "rejected",
                Some("failed") => "failed",
                Some("running" | "queued") => "running",
                _ => "unknown",
            };
            result["evidence"] = serde_json::json!({"before":r["before"],"after":r["after"],"checks_ok":r["checks_ok"]});
        }
        result["result"] = serde_json::json!(status);
        result["reviewed_by"] = serde_json::json!(actor.name);
        result["reviewed_at"] = serde_json::json!(SystemTime::now());
        result["after"] = observed(source);
        audit(
            fleet.access.audit.clone().ok_or(StatusCode::FORBIDDEN)?,
            result.clone(),
        )
        .await?;
    }
    Ok(Json(batch))
}

pub(super) async fn batch(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    Json(batch): Json<Batch>,
) -> Result<([(&'static str, String); 1], Json<BTreeMap<String, String>>), StatusCode> {
    let policy = &fleet.access;
    if actor.role == Role::Viewer {
        return Err(StatusCode::FORBIDDEN);
    }
    if matches!(
        batch.action,
        Action::Reset | Action::Deploy | Action::Upgrade
    ) && actor.role != Role::Admin
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let audit_path = policy.audit.clone().ok_or(StatusCode::FORBIDDEN)?;
    if batch.nodes.is_empty()
        || batch.nodes.len() > 32
        || batch.nodes.iter().collect::<BTreeSet<_>>().len() != batch.nodes.len()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    for name in &batch.nodes {
        if !fleet
            .sources
            .get(name)
            .is_some_and(|s| s.managed && actor.allows(s))
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    let version = batch.version.as_deref().unwrap_or_default();
    let target = batch.target.as_deref().unwrap_or_default();
    let ok = match batch.action {
        Action::Deploy => batch.target.is_none() && policy.configs.contains_key(version),
        Action::Upgrade => {
            batch.target.is_none()
                && (if batch
                    .nodes
                    .iter()
                    .all(|n| fleet.sources[n].updater.is_some())
                {
                    version == "latest" || stable(version)
                } else {
                    batch
                        .nodes
                        .iter()
                        .all(|n| fleet.sources[n].updater.is_none())
                        && policy.upgrades.contains_key(version)
                })
        }
        _ => batch.version.is_none() && valid(target),
    };
    if !ok {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Once admitted, finish the audit even if the HTTP caller disconnects.
    tokio::spawn(execute_batch(fleet, actor, batch, audit_path))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn execute_batch(
    fleet: Fleet,
    actor: Actor,
    mut batch: Batch,
    audit_path: PathBuf,
) -> Result<([(&'static str, String); 1], Json<BTreeMap<String, String>>), StatusCode> {
    let policy = &fleet.access;
    let _permit = policy.busy.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    // Resolve once per batch. A later release must not split the fleet.
    if batch.action == Action::Upgrade
        && batch.version.as_deref() == Some("latest")
        && let Some((base, key)) = &fleet.sources[&batch.nodes[0]].updater
    {
        let version = base
            .client
            .get(base.url.join("v1/release").unwrap())
            .bearer_auth(key)
            .timeout(Duration::from_secs(260))
            .send()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .error_for_status()
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .text()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        if !stable(&version) {
            return Err(StatusCode::BAD_GATEWAY);
        }
        batch.version = Some(version);
    }
    let started = SystemTime::now();
    let batch_id = format!(
        "{:x}-{:x}",
        started
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    );
    let inventory = batch
        .nodes
        .iter()
        .map(|n| {
            let s = &fleet.sources[n];
            (n.clone(), serde_json::json!([s.group, s.identity]))
        })
        .collect::<BTreeMap<_, _>>();
    // Commit each request ID before sending anything. Even if the response
    // or result audit is lost, a review can ask the Agent without resubmitting.
    let operations = batch
        .nodes
        .iter()
        .enumerate()
        .filter(|_| batch.action != Action::Upgrade)
        .map(|(index, n)| (n.clone(), format!("{batch_id}-{index:x}")))
        .collect::<BTreeMap<_, _>>();
    audit(
        audit_path.clone(),
        serde_json::json!({"at":started,"batch_id":batch_id,"actor":actor.name,"intent":batch,"inventory":inventory,"operations":operations}),
    )
    .await?;
    let mut results = BTreeMap::new();
    for name in &batch.nodes {
        let source = &fleet.sources[name];
        let before = observed(source);
        let mut operation_id = operations.get(name).cloned();
        let result = if batch.action == Action::Upgrade {
            let version = batch.version.as_ref().unwrap();
            upgrade(
                policy.upgrades.get(version).map(PathBuf::as_path),
                name,
                version,
                source,
            )
            .await
        } else {
            let endpoint = source.endpoint.as_ref().ok_or(StatusCode::FORBIDDEN)?;
            let mut url = endpoint.url.clone();
            let action = match batch.action {
                Action::Check => "check",
                Action::Reset => "reset",
                Action::Restart => "restart",
                Action::Deploy => "reload",
                Action::Upgrade => unreachable!(),
            };
            url.set_path(&format!("/v1/{action}"));
            if let Some(target) = &batch.target {
                url.path_segments_mut().unwrap().push(target);
            }
            let mut req = endpoint
                .client
                .post(url)
                .header("x-track-operation", "true")
                .header("idempotency-key", &operations[name])
                .bearer_auth(source.token.as_ref().unwrap());
            if let Some(version) = &batch.version {
                req = req.json(&serde_json::json!({"path":policy.configs[version]}));
            }
            match req.send().await {
                Ok(r) if r.status() == StatusCode::ACCEPTED => {
                    operation_id = r
                        .headers()
                        .get("x-operation-id")
                        .and_then(|v| v.to_str().ok())
                        .filter(|s| valid(s))
                        .map(str::to_owned);
                    "queued".into()
                }
                Ok(r) => format!("http_{}", r.status().as_u16()),
                Err(_) => "unknown".into(),
            }
        };
        audit(audit_path.clone(),serde_json::json!({"at":SystemTime::now(),"started":started,"batch_id":batch_id,"actor":actor.name,"node":name,"result":result,"before":before,"after":observed(source),"operation_id":operation_id})).await?;
        let stop =
            batch.action == Action::Upgrade && result != "verified" && result != "already_current";
        results.insert(name.clone(), result);
        if stop {
            for pending in &batch.nodes[results.len()..] {
                audit(audit_path.clone(),serde_json::json!({"at":SystemTime::now(),"batch_id":batch_id,"actor":actor.name,"node":pending,"result":"not_attempted"})).await?;
                results.insert(pending.clone(), "not_attempted".into());
            }
            break;
        }
    }
    Ok(([("x-batch-id", batch_id)], Json(results)))
}

async fn upgrade(
    adapter: Option<&std::path::Path>,
    name: &str,
    version: &str,
    source: &Source,
) -> String {
    use std::process::Stdio;
    let probe = || {
        let endpoint = source.endpoint.as_ref().expect("managed pull node");
        let request = endpoint
            .client
            .get(endpoint.url.clone())
            .bearer_auth(source.token.as_ref().unwrap());
        fetch(request)
    };
    let current =
        |data: &Overview| data.status.ready && data.agent_version.as_deref() == Some(version);
    match probe().await {
        Ok(data) if current(&data) => return "already_current".into(),
        Ok(data) if data.status.ready && data.agent_version.is_some() => {}
        _ => return "preflight_failed".into(),
    }
    if let Some((base, key)) = &source.updater {
        let response = base
            .client
            .post(base.url.join("v1/upgrade").unwrap())
            .bearer_auth(key)
            .timeout(Duration::from_secs(900))
            .json(&serde_json::json!({"version":version}))
            .send()
            .await;
        match response {
            Ok(r) if r.status() == StatusCode::OK => {}
            Ok(r) => return format!("updater_http_{}", r.status().as_u16()),
            Err(_) => return "unknown".into(),
        }
    } else {
        let Some(adapter) = adapter else {
            return "preflight_failed".into();
        };
        let mut cmd = tokio::process::Command::new(adapter);
        cmd.arg(name)
            .arg(version)
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match tokio::time::timeout(Duration::from_secs(120), cmd.status()).await {
            Ok(Ok(s)) if s.success() => {}
            Ok(_) => return "adapter_failed".into(),
            Err(_) => return "adapter_timeout".into(),
        }
    }
    let verify = async {
        loop {
            if probe().await.is_ok_and(|data| current(&data)) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };
    match tokio::time::timeout(Duration::from_secs(60), verify).await {
        Ok(()) => "verified".into(),
        Err(_) => "unverified".into(),
    }
}
#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn latest_is_pinned_once_and_failed_node_stops_the_batch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let lookups = Arc::new(AtomicUsize::new(0));
        let lookup_count = lookups.clone();
        let (sent, mut received) = tokio::sync::mpsc::channel(3);
        let app=Router::new()
            .route("/v1/release",get(async move |headers:axum::http::HeaderMap|{
                assert_eq!(headers["authorization"],"Bearer key-one");
                lookup_count.fetch_add(1,Ordering::SeqCst);
                "2.0.0"
            }))
            .route("/v1/overview",get(async ||Json(serde_json::json!({
                "agent_version":"1.0.0","status":{"started_at":SystemTime::now(),"ready":true,"targets":[]},"metrics":{},
                "sampled_at":SystemTime::now(),"disks":[],"networks":[],"temperatures":[],
                "fans":[],"voltages":[],"processes":[],"degradations":[]
            }))))
            .route("/v1/upgrade",post(async move |headers:axum::http::HeaderMap,Json(body):Json<serde_json::Value>|{
                sent.send((headers["authorization"].clone(),body)).await.unwrap();
                StatusCode::CONFLICT
            }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut server = Server::from_toml(&format!(
            "[[nodes]]\nname='one'\nurl='http://{addr}'\n[[nodes]]\nname='two'\nurl='http://{addr}'"
        ))
        .unwrap();
        for (name, node) in &mut server.sources {
            node.managed = true;
            node.token = Some("agent-key".into());
            node.updater = Some((
                Endpoint {
                    url: format!("http://{addr}").parse().unwrap(),
                    client: reqwest::Client::new(),
                },
                format!("key-{name}"),
            ));
        }
        let audit = std::env::temp_dir().join(format!(
            "sw-updater-test-{}-{}.jsonl",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        server.access.audit = Some(audit.clone());
        let request = Batch {
            nodes: vec!["one".into(), "two".into()],
            action: Action::Upgrade,
            version: Some("latest".into()),
            target: None,
        };
        let (_, Json(results)) = batch(
            State(Arc::new(server)),
            Extension(Actor {
                name: Some("owner".into()),
                groups: None,
                role: Role::Admin,
            }),
            Json(request),
        )
        .await
        .unwrap();
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
        assert_eq!(results["one"], "updater_http_409");
        assert_eq!(results["two"], "not_attempted");
        let (auth, body) = received.try_recv().unwrap();
        assert_eq!(auth, "Bearer key-one");
        assert_eq!(body, serde_json::json!({"version":"2.0.0"}));
        assert!(received.try_recv().is_err());
        let log = std::fs::read_to_string(&audit).unwrap();
        assert!(log.contains("2.0.0") && !log.contains("key-one"));
        std::fs::remove_file(audit).unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn upgrade_stops_on_failure_and_requires_ready_version() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/v1/overview",
            get(async move || {
                let version = if calls.fetch_add(1, Ordering::Relaxed) < 2 {
                    "old"
                } else {
                    "new"
                };
                Json(serde_json::json!({"agent_version":version,
                "status":{"started_at":SystemTime::now(),"ready":true,"targets":[]},"metrics":{},
                "sampled_at":SystemTime::now(),"disks":[],"networks":[],"temperatures":[],
                "fans":[],"voltages":[],"processes":[],"degradations":[]}))
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut server =
            Server::from_toml(&format!("[[nodes]]\nname='one'\nurl='http://{addr}'")).unwrap();
        server.sources.get_mut("one").unwrap().token = Some("test".into());
        let fleet = Arc::new(server);
        let node = &fleet.sources["one"];
        let fail = std::path::Path::new("/usr/bin/false");
        assert_eq!(
            upgrade(Some(fail), "one", "new", node).await,
            "adapter_failed"
        );
        assert_eq!(
            upgrade(
                Some(std::path::Path::new("/usr/bin/true")),
                "one",
                "new",
                node
            )
            .await,
            "verified"
        );
        assert_eq!(
            upgrade(Some(fail), "one", "new", node).await,
            "already_current"
        );
    }
    use super::*;
    #[test]
    fn scoped_accounts_fail_closed_on_configuration_errors() {
        let config = |groups: &str| {
            format!(
                r#"
            [[nodes]]
            name="agent"
            group="east"
            url="http://127.0.0.1"
            [[users]]
            name="reader"
            role="viewer"
            token_env="CARGO_PKG_VERSION"
            groups={groups}
        "#
            )
        };
        assert!(Server::from_toml(&config("['east']")).is_ok());
        for groups in ["[]", "['']", "['east','east']", "['west']", "['*']"] {
            assert!(Server::from_toml(&config(groups)).is_err(), "{groups}");
        }
    }

    #[tokio::test]
    async fn group_scope_protects_all_reads_and_rejects_mixed_batches_before_dispatch() {
        let mut server = Server::from_toml(
            r#"
            audit_path="unused/scope-audit.jsonl"
            [[users]]
            name="oncall"
            role="operator"
            token_env="CARGO_PKG_VERSION"
            groups=["east"]
            [[nodes]]
            name="a"
            group="east"
            url="http://127.0.0.1"
            [[nodes]]
            name="b"
            group="west"
            url="http://127.0.0.1"
            [[nodes]]
            name="c"
            group="east"
            url="http://127.0.0.1"
        "#,
        )
        .unwrap();
        for name in ["a", "b", "c"] {
            let src = server.sources.get_mut(name).unwrap();
            src.endpoint = None;
            src.push = Some(format!("push-{name}"));
            if name == "c" {
                continue;
            }
            src.managed = true;
            let mut reading = server.sources[name].reading.lock().unwrap();
            let prev = reading.health();
            reading.pushed = Some(MetricsReport {
                node_ips: vec!["192.0.2.1".parse().unwrap()],
                services_total: if name == "b" { 99 } else { 2 },
                ..Default::default()
            });
            server.record(name, &mut reading, prev);
        }
        let (app, _workers) = server.start();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let get = |path: &str| {
            client
                .get(format!("{url}/{path}"))
                .bearer_auth(env!("CARGO_PKG_VERSION"))
        };
        for path in [
            "nodes/b",
            "nodes/b/history",
            "nodes/c",
            "nodes/c/history",
            "report?group=west",
        ] {
            assert_eq!(get(path).send().await.unwrap().status(), 404, "{path}");
        }
        assert_eq!(
            client
                .get(format!("{url}/report"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        let json = async |path: &str| {
            get(path)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        };
        assert_eq!(json("session").await["groups"], serde_json::json!(["east"]));
        assert_eq!(
            json("nodes?ip=192.0.2.1").await.as_array().unwrap().len(),
            1
        );
        assert_eq!(json("nodes/a/history").await[0]["critical"], 0);
        assert_eq!(json("events?limit=1").await[0]["node"], "a");
        let report = json("report").await;
        assert_eq!(report["total"]["configured"], 2);
        assert_eq!(report["total"]["online"], 1);
        assert_eq!(report["total"]["pending"], 1);
        assert_eq!(report["total"]["services"], 2);
        assert!(report["groups"].get("west").is_none());
        assert_eq!(json("report?group=east").await["total"], report["total"]);
        assert_eq!(
            get("report?groups=east").send().await.unwrap().status(),
            400
        );
        let response = client
            .post(format!("{url}/actions"))
            .bearer_auth(env!("CARGO_PKG_VERSION"))
            .json(&serde_json::json!({"nodes":["a","b"],"action":"restart","target":"app"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }

    #[tokio::test]
    async fn incomplete_results_and_reassignment_never_replay_or_cross_scope() {
        let path = std::env::temp_dir().join(format!(
            "sw-audit-interrupt-{}-{:?}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = "[[nodes]]\nname='one'\ngroup='east'\nurl='http://127.0.0.1'";
        let mut server = Server::from_toml(cfg).unwrap();
        let mut admin = Actor::local_viewer();
        admin.role = Role::Admin;
        server.access.audit = Some(path.clone());
        server.sources.get_mut("one").unwrap().managed = true;
        audit(path.clone(),serde_json::json!({"actor":"alice","batch_id":"test","operations":{"one":"abcdef1234567890"},"intent":{"nodes":["one"],"action":"restart","target":"web"},"inventory":{"one":["east",null]}})).await.unwrap();
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"node\":")
            .unwrap();
        let (truncated, rows) = read_batches(&server, &admin).await.unwrap();
        assert!(truncated);
        assert_eq!(rows[0].results["one"]["result"], "unknown");
        assert_eq!(rows[0].results["one"]["operation_id"], "abcdef1234567890");
        assert!(read_batches(&server, &Actor::local_viewer()).await.is_err());
        audit(
            path.clone(),
            serde_json::json!({"node":"one","batch_id":"test","result":"queued"}),
        )
        .await
        .unwrap();
        assert_eq!(
            read_batches(&server, &admin).await.unwrap().1[0].results["one"]["result"],
            "queued"
        );
        server.sources.get_mut("one").unwrap().group = "west".into();
        assert!(read_batches(&server, &admin).await.unwrap().1.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn authenticated_actions_are_scoped_audited_and_forwarded() {
        let agent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = agent.local_addr().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let app = Router::new().route(
            "/v1/{*path}",
            post(
                async move |Path(path): Path<String>,
                            headers: axum::http::HeaderMap,
                            body: String| {
                    assert_eq!(headers["authorization"], "Bearer node-key");
                    assert_eq!(headers["x-track-operation"], "true");
                    assert!(crate::model::operation::valid_id(
                        headers["idempotency-key"].to_str().unwrap()
                    ));
                    tx.send((path, body)).await.unwrap();
                    (StatusCode::ACCEPTED, [("x-operation-id", "abc-1")])
                },
            ),
        );
        let app=app.route("/v1/operations/abc-1",get(async || Json(serde_json::json!({"id":"abc-1","action":"check","target":"web","state":"completed","checks_ok":false}))));
        tokio::spawn(async move { axum::serve(agent, app).await.unwrap() });
        let mut server =
            Server::from_toml(&format!("[[nodes]]\nname='one'\nurl='http://{addr}'")).unwrap();
        let path = std::env::temp_dir().join(format!(
            "sw-audit-{}-{}.jsonl",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        server.access.audit = Some(path.clone());
        server
            .access
            .configs
            .insert("v2".into(), "/srv/v2.toml".into());
        let node = server.sources.get_mut("one").unwrap();
        node.managed = true;
        node.token = Some("node-key".into());
        for (name, role) in [
            ("viewer", Role::Viewer),
            ("operator", Role::Operator),
            ("admin", Role::Admin),
        ] {
            server.access.users.push((
                format!("{name}-key"),
                Actor {
                    name: Some(name.into()),
                    groups: None,
                    role,
                },
            ));
        }
        let (app, _workers) = server.start();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/actions", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let session = url.replace("/actions", "/session");
        assert_eq!(client.get(&session).send().await.unwrap().status(), 401);
        let actor = client
            .get(&session)
            .bearer_auth("operator-key")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(
            actor,
            serde_json::json!({"name":"operator","role":"operator"})
        );
        let check = serde_json::json!({"nodes":["one"],"action":"check","target":"web"});
        let deploy = serde_json::json!({"nodes":["one"],"action":"deploy","version":"v2"});
        for (user, payload, code) in [
            ("unknown", check.clone(), 401),
            ("viewer", check.clone(), 403),
            ("operator", deploy.clone(), 403),
            (
                "admin",
                serde_json::json!({"nodes":["one","missing"],"action":"restart","target":"web"}),
                403,
            ),
            (
                "admin",
                serde_json::json!({"nodes":["one"],"action":"deploy","version":"../no"}),
                400,
            ),
            ("operator", check.clone(), 200),
            ("admin", deploy, 200),
        ] {
            let response = client
                .post(&url)
                .bearer_auth(format!("{user}-key"))
                .json(&payload)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), code);
            if code == 200 {
                assert_eq!(
                    response.json::<serde_json::Value>().await.unwrap()["one"],
                    "queued"
                );
            }
        }
        assert_eq!(rx.try_recv().unwrap().0, "check/web");
        let (action, body) = rx.try_recv().unwrap();
        assert_eq!(action, "reload");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["path"],
            "/srv/v2.toml"
        );
        assert!(rx.try_recv().is_err());
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.lines().count(), 4);
        let view = client
            .get(format!("{url}/recent"))
            .bearer_auth("operator-key")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let batches = view["batches"].as_array().unwrap();
        assert_eq!(batches.len(), 1);
        let id = batches[0]["batch_id"].as_str().unwrap();
        let receipt = client
            .post(format!("{url}/{id}/review"))
            .bearer_auth("operator-key")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(receipt["results"]["one"]["result"], "completed");
        assert_eq!(receipt["results"]["one"]["evidence"]["checks_ok"], false);
        assert!(rx.try_recv().is_err());
        assert!(!log.contains("-key"));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(
            client
                .post(url)
                .bearer_auth("operator-key")
                .json(&check)
                .send()
                .await
                .unwrap()
                .status(),
            503
        );
        assert!(rx.try_recv().is_err());
        std::fs::remove_dir(path).unwrap();
    }
}
