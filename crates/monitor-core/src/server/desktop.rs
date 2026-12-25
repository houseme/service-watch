//! GPUI is confined to the main thread. Tokio reads only the Server's HTTP API.
use super::{Event, MetricsReport, Overview, Sample, Server, Summary};
use gpui_kit::{
    Bounds, Div, Entity, FontWeight, SharedString, Subscription, Window, WindowBounds,
    WindowOptions,
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::*,
    px, rgb, size,
};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    net::SocketAddr,
    time::{Duration, SystemTime},
};
use tokio::sync::{mpsc, watch};

type Node = Summary<String>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

impl Server {
    pub async fn run_desktop(self) -> Result<()> {
        self.run_desktop_with_tls(None).await
    }

    pub async fn run_desktop_with_tls(self, settings: Option<crate::tls::ClientTls>) -> Result<()> {
        let https = self.tls.is_some();
        let listener = tokio::net::TcpListener::bind(self.listen).await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(self.serve(listener));
        let result = open_with_tls(address, https, settings);
        server.abort();
        result
    }
}

pub fn open(address: SocketAddr) -> Result<()> {
    open_with_tls(address, false, None)
}

pub fn open_with_tls(
    address: SocketAddr,
    https: bool,
    settings: Option<crate::tls::ClientTls>,
) -> Result<()> {
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("desktop requires a loopback Server address and non-zero port".into());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(8));
    let scheme = if https { "https" } else { "http" };
    let base = format!("{scheme}://{address}/v1");
    let client = match settings {
        Some(tls) => tls.client(&url::Url::parse(&base)?, client)?,
        None => client.build()?,
    };
    let (query, requests) = watch::channel(Query {
        token: std::env::var("SERVICE_WATCH_SERVER_TOKEN").unwrap_or_default(),
        ..Default::default()
    });
    let (results, updates) = mpsc::channel(1);
    let worker = tokio::spawn(poll(client, base, requests, results));
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1140.), px(760.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.), px(600.))),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    window.set_window_title("Service Watch · 节点监控");
                    cx.activate(true);
                    cx.new(|cx| Dashboard::new(address, query, updates, window, cx))
                },
            )
            .detach_and_log_err(cx);
        });
    worker.abort();
    Ok(())
}

#[derive(Clone, Default)]
struct Query {
    token: String,
    selected: Option<String>,
    generation: u64,
}
#[derive(Deserialize)]
struct Detail {
    overview: Option<Overview>,
    pushed: Option<MetricsReport>,
    error: Option<String>,
}
struct Data {
    nodes: Vec<Node>,
    events: Option<Vec<Event<String>>>,
    detail: Option<Detail>,
    history: Option<Vec<Sample>>,
    selected: Option<String>,
    at: SystemTime,
}
enum Failure {
    Unauthorized,
    Unavailable,
}
type Response<T> = std::result::Result<T, Failure>;
type Update = (u64, Response<Data>);
const RECENT_EVENTS: usize = 12;
const CHART_SAMPLES: usize = 48;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

async fn read<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    token: &str,
) -> Response<T> {
    let request = |endpoint: &str| {
        let req = client.get(endpoint);
        if token.is_empty() {
            req
        } else {
            req.bearer_auth(token)
        }
    };
    let mut response = request(url)
        .send()
        .await
        .map_err(|_| Failure::Unavailable)?;
    // Older Servers reject unknown history parameters. Retry only on 400,
    // never on credential failure, timeout or archive unavailability.
    if response.status() == reqwest::StatusCode::BAD_REQUEST
        && let Some((base, _)) = url.split_once("?limit=")
    {
        response = request(base)
            .send()
            .await
            .map_err(|_| Failure::Unavailable)?;
    }
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(Failure::Unauthorized),
        _ => return Err(Failure::Unavailable),
    }
    let length = response.content_length().unwrap_or_default();
    if length > MAX_RESPONSE_BYTES as u64 {
        return Err(Failure::Unavailable);
    }
    let mut bytes = Vec::with_capacity(length as usize);
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Unavailable)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(Failure::Unavailable);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Unavailable)
}

fn optional<T>(value: Response<T>) -> Response<Option<T>> {
    match value {
        Ok(data) => Ok(Some(data)),
        Err(Failure::Unavailable) => Ok(None),
        Err(e) => Err(e),
    }
}
// Node names and groups are ASCII by the Server's inventory validation.
fn contains_query(field: &str, query: &str) -> bool {
    query.is_empty()
        || field
            .as_bytes()
            .windows(query.len())
            .any(|s| s.eq_ignore_ascii_case(query.as_bytes()))
}

fn priority(n: &Node) -> u8 {
    if n.state == "offline" {
        0
    } else if n.needs_attention == Some(true)
        || n.ready == Some(false)
        || n.critical.unwrap_or(0) > 0
        || n.fatal.unwrap_or(0) > 0
        || n.services_pending.unwrap_or(0) > 0
    {
        1
    } else if n.state == "pending" {
        2
    } else {
        3
    }
}
async fn snapshot(client: &reqwest::Client, base: &str, q: &Query) -> Response<Data> {
    let events_url = format!("{base}/events?limit={RECENT_EVENTS}");
    let nodes_url = format!("{base}/nodes");
    let (mut nodes, events) =
        tokio::try_join!(read::<Vec<Node>>(client, &nodes_url, &q.token), async {
            optional(read(client, &events_url, &q.token).await)
        })?;
    nodes.sort_by_key(priority);
    let selected = q
        .selected
        .as_ref()
        .filter(|name| nodes.iter().any(|n| n.name == **name))
        .or_else(|| {
            nodes
                .iter()
                .find(|n| n.state == "online")
                .or_else(|| nodes.first())
                .map(|n| &n.name)
        })
        .cloned();
    let (detail, history) = if let Some(name) = &selected {
        if !super::valid(name) {
            return Err(Failure::Unavailable);
        }
        let detail_url = format!("{nodes_url}/{name}");
        let history_url = format!("{detail_url}/history?limit={CHART_SAMPLES}");
        tokio::try_join!(
            async { optional(read(client, &detail_url, &q.token).await) },
            async { optional(read(client, &history_url, &q.token).await) }
        )?
    } else {
        (None, None)
    };
    Ok(Data {
        nodes,
        events,
        selected,
        detail,
        history,
        at: SystemTime::now(),
    })
}
async fn poll(
    client: reqwest::Client,
    base: String,
    mut queries: watch::Receiver<Query>,
    results: mpsc::Sender<Update>,
) {
    loop {
        let query = queries.borrow_and_update().clone();
        let result = tokio::select! {
            changed=queries.changed()=>{if changed.is_err(){break} continue},
            data=snapshot(&client,&base,&query)=>data
        };
        if results.send((query.generation, result)).await.is_err() {
            break;
        }
        tokio::select! {
            _=tokio::time::sleep(Duration::from_secs(5))=>{},
            changed=queries.changed()=>if changed.is_err(){break}
        }
    }
}

const INK: u32 = 0x152939;
const MUTED: u32 = 0x617589;
const TEAL: u32 = 0x08786d;
const RED: u32 = 0xb63e3b;
const GOLD: u32 = 0xa65a09;
const EDGE: u32 = 0xdfe7ec;
fn label(text: impl Into<SharedString>, color: u32) -> Div {
    div().text_color(rgb(color)).text_sm().child(text.into())
}
fn panel() -> Div {
    v_flex()
        .bg(rgb(0xffffff))
        .border_1()
        .border_color(rgb(EDGE))
        .rounded_lg()
        .p_4()
        .gap_3()
}
fn pair(title: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    h_flex()
        .justify_between()
        .gap_2()
        .child(label(title, MUTED))
        .child(label(value, INK).text_ellipsis())
}
fn age(t: Option<SystemTime>) -> String {
    match t.and_then(|t| t.elapsed().ok()).map(|d| d.as_secs()) {
        None => "—".into(),
        Some(0..=9) => "刚刚".into(),
        Some(s @ 10..=59) => format!("{s} 秒前"),
        Some(s @ 60..=3599) => format!("{} 分钟前", s / 60),
        Some(s) => format!("{} 小时前", s / 3600),
    }
}
fn gib(n: Option<u64>) -> String {
    n.map_or_else(
        || "—".into(),
        |v| format!("{:.1} GiB", v as f64 / 1073741824.),
    )
}
fn cpu(n: Option<f32>) -> String {
    n.map_or_else(|| "—".into(), |v| format!("{v:.1}%"))
}
fn status(n: &Node) -> (&'static str, u32) {
    match priority(n) {
        0 => ("离线", RED),
        1 => ("异常", GOLD),
        2 => ("等待", MUTED),
        _ => ("在线", TEAL),
    }
}

struct Dashboard {
    address: SocketAddr,
    query: watch::Sender<Query>,
    data: Option<Data>,
    error: Option<Failure>,
    search: Entity<InputState>,
    token: Entity<InputState>,
    filter: usize,
    _search: Subscription,
}
impl Dashboard {
    fn new(
        address: SocketAddr,
        query: watch::Sender<Query>,
        mut updates: mpsc::Receiver<Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索节点、分组或 IP"));
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Server 访问令牌")
        });
        let subscription = cx.subscribe(&search, |_, _, e, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify()
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some((generation, result)) = updates.recv().await {
                if this
                    .update(cx, |this, cx| {
                        if this.query.borrow().generation != generation {
                            return;
                        }
                        match result {
                            Ok(data) => {
                                this.error = None;
                                this.data = Some(data)
                            }
                            Err(error) => {
                                if matches!(error, Failure::Unauthorized) {
                                    this.data = None
                                }
                                this.error = Some(error)
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            address,
            query,
            data: None,
            error: None,
            search,
            token,
            filter: 0,
            _search: subscription,
        }
    }
    fn refresh(&self, name: Option<String>) {
        self.query.send_modify(|q| {
            if name.is_some() {
                q.selected = name
            }
            q.generation += 1
        });
    }
}

fn details(data: &Data) -> Div {
    let Some(node) = data
        .nodes
        .iter()
        .find(|n| Some(&n.name) == data.selected.as_ref())
    else {
        return panel().child("请选择节点");
    };
    let (state, color) = status(node);
    let mut card = panel()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .text_ellipsis()
                        .font_weight(FontWeight::BOLD)
                        .child(node.name.clone()),
                )
                .child(label(state, color)),
        )
        .child(pair("最近成功", age(node.last_success)))
        .child(pair(
            "接入方式",
            if node.push {
                "签名推送"
            } else {
                "主动拉取"
            },
        ));
    for ip in &node.node_ips {
        card = card.child(pair("节点 IP", ip.to_string()));
    }
    let Some(detail) = &data.detail else {
        return card.child(label("节点详情暂不可用", GOLD));
    };
    if let Some(e) = detail.error.as_ref().or(node.error.as_ref()) {
        card = card.child(label(format!("连接异常 · {e}，以下为历史快照"), RED));
    }
    if let Some(report) = &detail.overview {
        if let Some(sys) = &report.system {
            card = card
                .child(pair(
                    "系统",
                    format!(
                        "{} {} · {}",
                        sys.os,
                        sys.os_version.as_deref().unwrap_or(""),
                        sys.arch
                    ),
                ))
                .child(pair("逻辑核心", sys.logical_cpus.to_string()));
        }
        card = card
            .child(pair(
                "Agent 版本",
                report.agent_version.clone().unwrap_or_default(),
            ))
            .child(pair("采集时间", age(Some(report.sampled_at))))
            .child(pair("CPU", cpu(report.cpu_percent)))
            .child(pair(
                "内存",
                format!(
                    "{} / {}",
                    gib(report.memory_used_bytes),
                    gib(report.memory_total_bytes)
                ),
            ));
    }
    if let Some(m) = detail
        .overview
        .as_ref()
        .map(|d| &d.metrics)
        .or(detail.pushed.as_ref())
    {
        if m.memory_high_processes > 0 {
            card = card.child(label(
                format!("RSS 高位进程 {}", m.memory_high_processes),
                RED,
            ));
        }
        if let Some(stats) = m.collection {
            if !stats.healthy() {
                card = card.child(label(
                    if stats.unavailable {
                        "采集不可用"
                    } else {
                        "采样过期 · 上次快照"
                    },
                    RED,
                ));
            }
            card = card.child(pair(
                "采集耗时 / 样本年龄",
                format!("{} ms / {} ms", stats.duration_ms, stats.age_ms),
            ));
        }
        if let Some(h) = &m.host {
            if detail.overview.is_none() {
                card = card
                    .child(pair("CPU", cpu(h.cpu_percent)))
                    .child(pair("已用内存", gib(h.memory_used_bytes)));
            }
            card = card
                .child(pair(
                    "可用内存 / 已用 Swap",
                    format!(
                        "{} / {}",
                        gib(h.memory_available_bytes),
                        gib(h.swap_used_bytes)
                    ),
                ))
                .child(pair(
                    "最高磁盘占用",
                    h.disk_max_used_percent
                        .map_or_else(|| "—".to_owned(), |v| format!("{v:.1}%")),
                ))
                .child(pair(
                    "最高温度",
                    h.max_temperature_celsius
                        .map_or_else(|| "—".to_owned(), |v| format!("{v:.1} °C")),
                ));
        }
        card = card
            .child(pair(
                "服务存活",
                format!("{} / {}", m.services_running, m.services_total),
            ))
            .child(pair(
                "检查结果",
                format!(
                    "正常 {}   警告 {}   严重 {}",
                    m.checks_ok, m.checks_warning, m.checks_critical
                ),
            ))
            .child(pair(
                "待就绪 / 锁定",
                format!("{} / {}", m.services_pending, m.fatal_targets),
            ))
            .child(pair(
                "意外退出 / 启动失败",
                format!("{} / {}", m.unexpected_exits_total, m.spawn_failures_total),
            ));
    }
    if let Some(samples) = &data.history {
        let recent = &samples[samples.len().saturating_sub(CHART_SAMPLES)..];
        if !recent.is_empty() {
            let host = recent.iter().any(|s| s.cpu_percent.is_some());
            let max = recent.iter().map(|s| s.critical).max().unwrap_or(0).max(1);
            let mut chart = h_flex()
                .items_end()
                .gap_px()
                .h(px(64.))
                .w_full()
                .bg(rgb(0xf1f6f7));
            for s in recent {
                let level = if host {
                    s.cpu_percent.unwrap_or_default() / 100.
                } else {
                    s.critical as f32 / max as f32
                };
                chart = chart.child(
                    div()
                        .flex_1()
                        .h(px(64. * level.clamp(0., 1.)))
                        .bg(rgb(if host { TEAL } else { RED })),
                );
            }
            let title = if host {
                "CPU · 0–100%"
            } else {
                "严重检查 · 相对峰值"
            };
            card = card
                .child(pair(title, format!("最近 {} 次", recent.len())))
                .child(chart);
        }
    } else {
        card = card.child(label("历史数据暂不可用", GOLD))
    }
    if let Some(d) = &detail.overview {
        if !d.status.targets.is_empty() {
            card = card.child(label("监控目标", TEAL).font_weight(FontWeight::BOLD));
            let mut targets: Vec<_> = d.status.targets.iter().collect();
            targets.sort_by_key(|t| std::cmp::Reverse(t.health.rank()));
            for target in targets {
                card = card.child(pair(
                    target.name.clone(),
                    match target.health {
                        crate::model::control::HealthLevel::Ok => "正常",
                        crate::model::control::HealthLevel::Warning => "警告",
                        crate::model::control::HealthLevel::Critical => "严重",
                    },
                ));
                if let Some(s) = &target.service {
                    if let Some(state) = target.recovery {
                        card = card.child(pair("恢复状态", format!("{state:?}")));
                    }
                    if let Some(ms) = s.retry_in_ms {
                        card = card.child(pair("重试等待", format!("{ms} ms")));
                    }
                    if let Some(error) = &s.spawn_error {
                        card = card.child(pair("启动失败", error.clone()));
                    }
                    if let Some(exit) = &s.last_unexpected_exit {
                        card = card.child(pair(
                            "上次意外退出",
                            format!("{} · {}", age(Some(exit.at)), exit),
                        ));
                    }
                }
            }
        }
        for disk in &d.disks {
            card = card.child(pair(
                disk.name.clone(),
                format!("可用 {}", gib(Some(disk.available_bytes))),
            ));
        }
    }
    card
}

impl Render for Dashboard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = v_flex()
            .size_full()
            .bg(rgb(0xf3f7f9))
            .text_color(rgb(INK))
            .p_5()
            .gap_4();
        let text = match self.error {
            Some(Failure::Unauthorized) => "请使用 Server 用户令牌登录".to_owned(),
            Some(Failure::Unavailable) => "无法连接，数据可能已过期".to_owned(),
            None => self.data.as_ref().map_or_else(
                || "正在连接…".into(),
                |d| format!("{}更新  ·  每 5 秒刷新", age(Some(d.at))),
            ),
        };
        root = root.child(
            h_flex()
                .gap_3()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .child("Service Watch"),
                )
                .child(label(self.address.to_string(), MUTED))
                .child(div().flex_1())
                .child(label(text, if self.error.is_some() { RED } else { TEAL }))
                .child(
                    Button::new("refresh")
                        .small()
                        .label("刷新")
                        .on_click(cx.listener(|this, _, _, _| this.refresh(None))),
                ),
        );
        if matches!(self.error, Some(Failure::Unauthorized)) {
            return root.child(
                v_flex().flex_1().justify_center().items_center().child(
                    panel()
                        .w(px(390.))
                        .child("连接本地管理中心")
                        .child(Input::new(&self.token))
                        .child(
                            Button::new("login")
                                .primary()
                                .label("连接")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let token = this.token.read(cx).value().trim().to_owned();
                                    this.token
                                        .update(cx, |state, cx| state.set_value("", window, cx));
                                    this.query.send_modify(|q| {
                                        q.token = token;
                                        q.generation += 1;
                                    });
                                })),
                        ),
                ),
            );
        }
        let Some(data) = &self.data else {
            return root.child(panel().child("等待 Server 响应，请确认本机地址与端口。"));
        };
        let stats = [
            ("全部节点", data.nodes.len(), INK),
            (
                "在线",
                data.nodes.iter().filter(|n| n.state == "online").count(),
                TEAL,
            ),
            (
                "离线",
                data.nodes.iter().filter(|n| n.state == "offline").count(),
                RED,
            ),
            (
                "在线异常",
                data.nodes.iter().filter(|n| priority(n) == 1).count(),
                GOLD,
            ),
        ];
        let mut cards = h_flex().gap_3();
        for (i, (name, value, color)) in stats.into_iter().enumerate() {
            cards = cards.child(
                panel()
                    .id(("filter", i))
                    .flex_1()
                    .gap_1()
                    .cursor_pointer()
                    .when(self.filter == i, |d| {
                        d.border_color(rgb(TEAL)).bg(rgb(0xeaf8f5))
                    })
                    .child(label(name, MUTED))
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(color))
                            .child(value.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = i;
                        cx.notify()
                    })),
            );
        }
        root = root.child(cards);
        let search = self.search.read(cx).value();
        let query = search.trim();
        let mut rows = v_flex().id("nodes").flex_1().overflow_y_scroll().gap_1();
        let mut count = 0;
        for (i, n) in data.nodes.iter().enumerate() {
            if !contains_query(&n.name, query)
                && !contains_query(&n.group, query)
                && !n
                    .node_ips
                    .iter()
                    .any(|ip| contains_query(&ip.to_string(), query))
            {
                continue;
            }
            if !match self.filter {
                1 => n.state == "online",
                2 => n.state == "offline",
                3 => priority(n) == 1,
                _ => true,
            } {
                continue;
            }
            count += 1;
            let (state, color) = status(n);
            let name = n.name.clone();
            let live = n.state == "online";
            let memory = n
                .memory_total_bytes
                .filter(|t| *t > 0)
                .zip(n.memory_used_bytes)
                .map(|(total, used)| 100. * used as f32 / total as f32);
            rows = rows.child(
                h_flex()
                    .id(("node", i))
                    .cursor_pointer()
                    .rounded_md()
                    .px_2()
                    .py_2()
                    .gap_2()
                    .flex_shrink_0()
                    .when(data.selected.as_ref() == Some(&name), |d| {
                        d.bg(rgb(0xe4f4f1))
                    })
                    .hover(|d| d.bg(rgb(0xe9eff4)))
                    .child(
                        v_flex()
                            .flex_1()
                            .overflow_hidden()
                            .child(
                                label(name.clone(), INK)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_ellipsis(),
                            )
                            .child(
                                label(
                                    if n.group.is_empty() {
                                        "未分组".into()
                                    } else {
                                        n.group.clone()
                                    },
                                    MUTED,
                                )
                                .text_xs()
                                .text_ellipsis(),
                            ),
                    )
                    .child(label(state, color).w(px(46.)))
                    .child(
                        label(
                            if live {
                                cpu(n.cpu_percent)
                            } else {
                                "—".into()
                            },
                            INK,
                        )
                        .w(px(64.)),
                    )
                    .child(label(if live { cpu(memory) } else { "—".into() }, INK).w(px(64.)))
                    .child(
                        label(
                            if live {
                                n.targets.unwrap_or_default().to_string()
                            } else {
                                "—".into()
                            },
                            INK,
                        )
                        .w(px(40.)),
                    )
                    .on_click(cx.listener(move |this, _, _, _| this.refresh(Some(name.clone())))),
            );
        }
        if count == 0 {
            rows = rows.child(label(
                if data.nodes.is_empty() {
                    "尚无节点，请在 Server 配置中添加节点或等待首次心跳。"
                } else {
                    "没有符合条件的节点"
                },
                MUTED,
            ))
        }
        let list = panel()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                h_flex().justify_between().child("节点总览").child(
                    div()
                        .w(px(220.))
                        .child(Input::new(&self.search).cleanable(true)),
                ),
            )
            .child(
                h_flex()
                    .px_2()
                    .gap_2()
                    .child(label("节点 / 分组", MUTED).flex_1())
                    .child(label("状态", MUTED).w(px(46.)))
                    .child(label("CPU", MUTED).w(px(64.)))
                    .child(label("内存", MUTED).w(px(64.)))
                    .child(label("目标", MUTED).w(px(40.))),
            )
            .child(rows);
        let mut events = panel().child("最近事件");
        if let Some(log) = &data.events {
            if log.is_empty() {
                events = events.child(label("暂无事件", MUTED))
            }
            for e in log.iter().rev().take(RECENT_EVENTS) {
                let message = e.error.clone().unwrap_or_else(|| {
                    format!(
                        "{}退出 +{} · 启动失败 +{} · 待就绪 {} · 警告 {} · 严重 {} · 锁定 {}",
                        if e.memory_high_processes.unwrap_or(0) > 0 {
                            "RSS 高位 · "
                        } else if e.collection.is_some_and(|c| !c.healthy()) {
                            "采集异常 · "
                        } else if e.ready == Some(false) {
                            "Agent 未就绪 · "
                        } else {
                            ""
                        },
                        e.unexpected_exits,
                        e.spawn_failures,
                        e.services_pending.unwrap_or(0),
                        e.warning.unwrap_or(0),
                        e.critical.unwrap_or(0),
                        e.fatal.unwrap_or(0)
                    )
                });
                events = events.child(v_flex().child(pair(e.node.clone(), age(Some(e.at)))).child(
                    label(
                        message,
                        if e.error.is_some()
                            || e.memory_high_processes.unwrap_or(0) > 0
                            || e.collection.is_some_and(|c| !c.healthy())
                            || e.ready == Some(false)
                            || e.warning.unwrap_or(0) > 0
                            || e.unexpected_exits > 0
                            || e.spawn_failures > 0
                            || e.services_pending.unwrap_or(0) > 0
                            || e.critical.unwrap_or(0) > 0
                            || e.fatal.unwrap_or(0) > 0
                        {
                            RED
                        } else {
                            MUTED
                        },
                    ),
                ));
            }
        } else {
            events = events.child(label("事件暂不可用", GOLD))
        }
        let right = v_flex()
            .id("detail")
            .overflow_y_scroll()
            .w(px(355.))
            .h_full()
            .gap_3()
            .child(details(data).flex_shrink_0())
            .child(events.flex_shrink_0());
        root.child(h_flex().flex_1().min_h_0().gap_4().child(list).child(right))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::get};

    #[test]
    fn search_matches_ascii_substrings_without_case_sensitivity() {
        assert!(contains_query("orders-EAST", ""));
        assert!(contains_query("orders-EAST", "s-ea"));
        assert!(contains_query("orders-EAST", "EAST"));
        assert!(!contains_query("east", "orders-east"));
    }

    #[tokio::test]
    async fn viewer_limits_reads_and_falls_back_for_legacy_history() {
        use axum::http::Uri;
        let (tx, mut received) = mpsc::channel(2);
        let app = Router::new()
            .route("/v1/nodes", get(async || Json(serde_json::json!([
                {"name":"edge","state":"online","group":"","push":true,"managed":false,"builtin_updater":false}
            ]))))
            .route("/v1/events", get(async |uri: Uri| {
                if uri.query() != Some("limit=12") {
                    return Err(StatusCode::UNPROCESSABLE_ENTITY);
                }
                Ok(Json(serde_json::json!([])))
            }))
            .route("/v1/nodes/edge/history", get(async move |uri: Uri| {
                tx.send(uri.query().map(str::to_owned)).await.unwrap();
                match uri.query() {
                    Some("limit=48") => Err(StatusCode::BAD_REQUEST),
                    Some(_) => Err(StatusCode::UNPROCESSABLE_ENTITY),
                    None => Ok(Json(serde_json::json!([]))),
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let data = snapshot(&client, &format!("http://{addr}/v1"), &Query::default())
            .await
            .ok()
            .unwrap();
        assert!(data.events.is_some());
        assert!(data.history.is_some());
        assert_eq!(received.try_recv().unwrap().as_deref(), Some("limit=48"));
        assert_eq!(received.try_recv().unwrap(), None);
    }

    #[tokio::test]
    async fn login_prompt_does_not_wait_for_a_stalled_events_request() {
        let app = Router::new()
            .route("/v1/nodes", get(async || StatusCode::UNAUTHORIZED))
            .route(
                "/v1/events",
                get(async || std::future::pending::<StatusCode>().await),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            snapshot(&client, &format!("http://{addr}/v1"), &Query::default()),
        )
        .await;
        assert!(matches!(result, Ok(Err(Failure::Unauthorized))));
    }

    #[test]
    fn rejects_non_local_servers_before_starting_gpui() {
        assert!(open("192.0.2.10:9180".parse().unwrap()).is_err());
        assert!(open("127.0.0.1:0".parse().unwrap()).is_err());
    }

    #[tokio::test]
    async fn desktop_reads_real_server_and_handles_empty_inventory() {
        let server = Server::from_toml("").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(server.serve(listener));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let data = snapshot(&client, &format!("http://{addr}/v1"), &Query::default())
            .await
            .ok()
            .unwrap();
        assert!(data.nodes.is_empty() && data.selected.is_none());
        assert!(data.events.unwrap().is_empty());
        task.abort();
        let _ = task.await;
        assert!(matches!(
            snapshot(&client, &format!("http://{addr}/v1"), &Query::default()).await,
            Err(Failure::Unavailable)
        ));
    }

    #[tokio::test]
    async fn authorized_summary_survives_history_outage_and_respects_selection() {
        let app=Router::new()
            .route("/v1/nodes",get(async |headers:axum::http::HeaderMap|{
                if headers.get("authorization").and_then(|v|v.to_str().ok())!=Some("Bearer fixture"){
                    return Err(StatusCode::UNAUTHORIZED);
                }
                Ok(Json(serde_json::json!([
                    {"name":"edge","state":"online","group":"east","push":true,"managed":false,"builtin_updater":false},
                    {"name":"down","state":"offline","group":"","push":false,"managed":false,"builtin_updater":false,"error":"unreachable"}
                ])))
            }))
            .route("/v1/nodes/edge",get(async ||Json(serde_json::json!({"pushed":{"checks_ok":3}}))))
            .route("/v1/nodes/edge/history",get(async ||StatusCode::SERVICE_UNAVAILABLE))
            .route("/v1/events",get(async ||Json(serde_json::json!([]))));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut query = Query::default();
        assert!(matches!(
            snapshot(&client, &format!("http://{addr}/v1"), &query).await,
            Err(Failure::Unauthorized)
        ));
        query.token = "fixture".into();
        let data = snapshot(&client, &format!("http://{addr}/v1"), &query)
            .await
            .ok()
            .unwrap();
        assert_eq!(data.nodes[0].name, "down");
        assert_eq!(data.selected.as_deref(), Some("edge"));
        assert_eq!(data.detail.unwrap().pushed.unwrap().checks_ok, 3);
        assert!(data.history.is_none());
        query.selected = Some("down".into());
        let data = snapshot(&client, &format!("http://{addr}/v1"), &query)
            .await
            .ok()
            .unwrap();
        assert_eq!(data.selected.as_deref(), Some("down"));
        assert!(data.detail.is_none());
    }
}
