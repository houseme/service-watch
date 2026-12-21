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
}
#[derive(Clone)]
pub(super) struct Actor {
    name: String,
    role: Role,
}

pub(super) struct Access {
    users: Vec<(String, Actor)>,
    pub(super) audit: Option<PathBuf>,
    configs: BTreeMap<String, String>,
    upgrades: BTreeMap<String, PathBuf>,
    busy: tokio::sync::Mutex<()>,
}
impl Access {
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
        } in users
        {
            let token = secret(&token_env)?;
            if !valid(&name) || accounts.iter().any(|(k, a)| k == &token || a.name == name) {
                return Err("invalid or duplicate user/token".into());
            }
            accounts.push((token, Actor { name, role }));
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
    if users.is_empty() {
        if req.uri().path() == "/v1/actions" && req.method() == axum::http::Method::POST {
            return StatusCode::FORBIDDEN.into_response();
        }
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
        if actor.role == Role::Viewer && req.method() == axum::http::Method::POST {
            return StatusCode::FORBIDDEN.into_response();
        }
        req.extensions_mut().insert(actor.clone());
    }
    let mut resp = next.run(req).await;
    resp.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    resp
}
pub(super) async fn session(actor: Option<Extension<Actor>>) -> Json<serde_json::Value> {
    match actor {
        Some(Extension(user)) => Json(serde_json::json!({"name":user.name, "role":user.role})),
        None => Json(serde_json::json!({"name":null,"role":"viewer"})),
    }
}

pub(super) async fn versions(State(fleet): State<Fleet>) -> Json<serde_json::Value> {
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
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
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
pub(super) async fn batch(
    State(fleet): State<Fleet>,
    Extension(actor): Extension<Actor>,
    Json(batch): Json<Batch>,
) -> Result<Json<BTreeMap<String, String>>, StatusCode> {
    let policy = &fleet.access;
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
        if !fleet.sources.get(name).is_some_and(|s| s.managed) {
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
) -> Result<Json<BTreeMap<String, String>>, StatusCode> {
    let policy = &fleet.access;
    let _permit = policy.busy.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    // Resolve once per batch. A later release must not split the fleet.
    if batch.action == Action::Upgrade
        && batch.version.as_deref() == Some("latest")
        && let Some((base, key)) = &fleet.sources[&batch.nodes[0]].updater
    {
        let version = fleet
            .client
            .get(base.join("v1/release").unwrap())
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
    audit(
        audit_path.clone(),
        serde_json::json!({"at":started,"actor":actor.name,"intent":batch}),
    )
    .await?;
    let mut results = BTreeMap::new();
    for name in &batch.nodes {
        let source = &fleet.sources[name];
        let result = if batch.action == Action::Upgrade {
            let version = batch.version.as_ref().unwrap();
            upgrade(
                &fleet,
                policy.upgrades.get(version).map(PathBuf::as_path),
                name,
                version,
                source,
            )
            .await
        } else {
            let mut url = source.url.clone().unwrap();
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
            let mut req = fleet
                .client
                .post(url)
                .bearer_auth(source.token.as_ref().unwrap());
            if let Some(version) = &batch.version {
                req = req.json(&serde_json::json!({"path":policy.configs[version]}));
            }
            match req.send().await {
                Ok(r) if r.status() == StatusCode::ACCEPTED => "queued".into(),
                Ok(r) => format!("http_{}", r.status().as_u16()),
                Err(_) => "unknown".into(),
            }
        };
        audit(audit_path.clone(),serde_json::json!({"at":SystemTime::now(),"started":started,"actor":actor.name,"node":name,"result":result})).await?;
        let stop =
            batch.action == Action::Upgrade && result != "verified" && result != "already_current";
        results.insert(name.clone(), result);
        if stop {
            for pending in &batch.nodes[results.len()..] {
                results.insert(pending.clone(), "not_attempted".into());
            }
            break;
        }
    }
    Ok(Json(results))
}

async fn upgrade(
    fleet: &Fleet,
    adapter: Option<&std::path::Path>,
    name: &str,
    version: &str,
    source: &Source,
) -> String {
    use std::process::Stdio;
    let probe = || {
        let request = fleet
            .client
            .get(source.url.as_ref().unwrap().clone())
            .bearer_auth(source.token.as_ref().unwrap());
        async move { fetch(&request).await }
    };
    let current =
        |data: &Overview| data.status.ready && data.agent_version.as_deref() == Some(version);
    match probe().await {
        Ok(data) if current(&data) => return "already_current".into(),
        Ok(data) if data.status.ready && data.agent_version.is_some() => {}
        _ => return "preflight_failed".into(),
    }
    if let Some((base, key)) = &source.updater {
        let response = fleet
            .client
            .post(base.join("v1/upgrade").unwrap())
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
                format!("http://{addr}").parse().unwrap(),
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
        let Json(results) = batch(
            State(Arc::new(server)),
            Extension(Actor {
                name: "owner".into(),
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
            upgrade(&fleet, Some(fail), "one", "new", node).await,
            "adapter_failed"
        );
        assert_eq!(
            upgrade(
                &fleet,
                Some(std::path::Path::new("/usr/bin/true")),
                "one",
                "new",
                node
            )
            .await,
            "verified"
        );
        assert_eq!(
            upgrade(&fleet, Some(fail), "one", "new", node).await,
            "already_current"
        );
    }
    use super::*;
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
                    tx.send((path, body)).await.unwrap();
                    StatusCode::ACCEPTED
                },
            ),
        );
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
                    name: name.into(),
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
