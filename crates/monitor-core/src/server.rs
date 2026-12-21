//! Read-only fleet monitoring. One bounded poll at a time per configured node.
use crate::model::control::Overview;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::watch;
use url::Url;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    listen: Option<SocketAddr>,
    interval_secs: Option<u64>,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    name: String,
    url: Url,
    token_env: Option<String>,
}

pub struct Server {
    listen: SocketAddr,
    interval: Duration,
    sources: BTreeMap<String, reqwest::RequestBuilder>,
}

#[derive(Default)]
struct Reading {
    last_success: Option<SystemTime>,
    error: Option<&'static str>,
    data: Option<Arc<Overview>>,
}

type Fleet = Arc<BTreeMap<String, watch::Receiver<Reading>>>;

#[derive(Serialize)]
struct Summary {
    name: String,
    state: &'static str,
    last_success: Option<SystemTime>,
    error: Option<&'static str>,
    ready: Option<bool>,
    targets: Option<usize>,
    critical: Option<u64>,
    fatal: Option<u64>,
    cpu_percent: Option<f32>,
    memory_used_bytes: Option<u64>,
    memory_total_bytes: Option<u64>,
}

impl Server {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let cfg: Config =
            toml::from_str(text).map_err(|e| format!("invalid server config: {}", e.message()))?;
        let listen = cfg.listen.unwrap_or_else(|| ([127, 0, 0, 1], 9180).into());
        if !listen.ip().is_loopback() {
            return Err("server requires a loopback listener".into());
        }
        let interval = cfg.interval_secs.unwrap_or(10);
        if !(2..=3600).contains(&interval) || cfg.nodes.len() > 256 {
            return Err("expected interval_secs 2..3600 and at most 256 nodes".into());
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(5.min(interval - 1)))
            .build()
            .map_err(|e| e.to_string())?;
        let mut sources = BTreeMap::new();
        for Node {
            name,
            mut url,
            token_env,
        } in cfg.nodes
        {
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
                || matches!(name.as_str(), "." | "..")
                || sources.contains_key(&name)
            {
                return Err("invalid or duplicate node name".into());
            }
            let local = match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
            if !(url.scheme() == "https" || local && url.scheme() == "http")
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || url.path() != "/"
            {
                return Err(format!(
                    "{name}: expected HTTPS origin or loopback HTTP origin"
                ));
            }
            url.set_path("/v1/overview");
            let mut request = client.get(url);
            if let Some(key) = token_env {
                let token =
                    std::env::var(&key).map_err(|_| format!("{name}: token unavailable"))?;
                if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(format!("{name}: invalid token"));
                }
                request = request.bearer_auth(token);
            } else if !local {
                return Err(format!("{name}: remote node requires token_env"));
            }
            sources.insert(name, request);
        }
        Ok(Self {
            listen,
            interval: Duration::from_secs(interval),
            sources,
        })
    }

    pub async fn run(self) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(self.listen).await?;
        eprintln!("Fleet dashboard http://{}", listener.local_addr()?);
        let (app, _workers) = self.start();
        axum::serve(listener, app).await
    }

    pub(crate) fn start(self) -> (Router, tokio::task::JoinSet<()>) {
        let mut fleet = BTreeMap::new();
        let mut workers = tokio::task::JoinSet::new();
        for (name, request) in self.sources {
            let (tx, rx) = watch::channel(Reading::default());
            fleet.insert(name, rx);
            workers.spawn(async move {
                let mut ticker = tokio::time::interval(self.interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticker.tick().await;
                    let result = fetch(&request).await;
                    tx.send_modify(|r| match result {
                        Ok(data) => {
                            r.data = Some(Arc::new(data));
                            r.last_success = Some(SystemTime::now());
                            r.error = None;
                        }
                        Err(error) => r.error = Some(error),
                    });
                }
            });
        }
        let app = Router::new()
            .route("/", get(async || Html(include_str!("fleet.html"))))
            .route("/health", get(async || StatusCode::OK))
            .route("/v1/nodes", get(nodes))
            .route("/v1/nodes/{name}", get(detail))
            .with_state(Arc::new(fleet));
        (app, workers)
    }
}

async fn fetch(request: &reqwest::RequestBuilder) -> Result<Overview, &'static str> {
    let mut response = request
        .try_clone()
        .ok_or("request")?
        .send()
        .await
        .map_err(|_| "unreachable")?;
    match response.status().as_u16() {
        200 => (),
        401 | 403 => return Err("unauthorized"),
        404 => return Err("unsupported"),
        _ => return Err("http_error"),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "incomplete")? {
        if body.len() + chunk.len() > 1024 * 1024 {
            return Err("oversized");
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "invalid_report")
}

async fn nodes(State(fleet): State<Fleet>) -> Json<Vec<Summary>> {
    Json(
        fleet
            .iter()
            .map(|(name, rx)| {
                let r = rx.borrow();
                let data = r.data.as_ref();
                Summary {
                    name: name.clone(),
                    state: if r.error.is_some() {
                        "offline"
                    } else if data.is_some() {
                        "online"
                    } else {
                        "pending"
                    },
                    error: r.error,
                    last_success: r.last_success,
                    ready: data.map(|d| d.status.ready),
                    targets: data.map(|d| d.status.targets.len()),
                    critical: data.map(|d| d.metrics.checks_critical),
                    fatal: data.map(|d| d.metrics.fatal_targets),
                    cpu_percent: data.and_then(|d| d.cpu_percent),
                    memory_used_bytes: data.and_then(|d| d.memory_used_bytes),
                    memory_total_bytes: data.and_then(|d| d.memory_total_bytes),
                }
            })
            .collect(),
    )
}

async fn detail(State(fleet): State<Fleet>, Path(name): Path<String>) -> axum::response::Response {
    let Some(rx) = fleet.get(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (last_success, error, data) = {
        let r = rx.borrow();
        (r.last_success, r.error, r.data.clone())
    };
    #[derive(Serialize)]
    struct Detail<'a> {
        last_success: Option<SystemTime>,
        error: Option<&'static str>,
        overview: Option<&'a Overview>,
    }
    Json(Detail {
        last_success,
        error,
        overview: data.as_deref(),
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_and_source_validation() {
        assert!(Server::from_toml("").unwrap().sources.is_empty());
        for invalid in [
            "listen='0.0.0.0:9180'",
            "interval_secs=0",
            "node=[]",
            "[[nodes]]\nname='a'\nurl='http://example.org'",
            "[[nodes]]\nname='a'\nurl='https://example.org'",
            "[[nodes]]\nname='a'\nurl='http://127.0.0.1?secret=x'",
            "[[nodes]]\nname='a'\nurl='http://127.0.0.1'\n[[nodes]]\nname='a'\nurl='http://127.0.0.2'",
        ] {
            assert!(Server::from_toml(invalid).is_err());
        }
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
                fetch(&client.get(format!("{url}/{path}"))).await.err(),
                Some(error)
            );
        }
    }
}
