//! supervise 真进程冒烟测试 (DESIGN §11.3,EXECUTION 阶段 3 验收的自动化固化)。
//! Unix 专用 (/bin/sleep、kill -9);Windows runner 由 cfg 门排除。
//!
//! 覆盖:① 冷启动 spawn + /status 身份;② kill -9 → 确定性死亡 → 自动拉活;
//! ③ crash loop(exit 23)→ 预算耗尽 → Fatal 闩锁。

#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use monitor_core::alert::{AlertCounters, AlertQueue};
use monitor_core::config::{Config, RestartCfg, ServiceCfg};
use monitor_core::eval::SchedulerHandles;
use monitor_core::model::control::{RecoveryState, StatusReport};
use monitor_core::recover::journal::JournalState;
use monitor_core::recover::process::ProcessManager;
use tokio::sync::{mpsc, watch};

struct Harness {
    status_rx: watch::Receiver<Arc<StatusReport>>,
    journal_dir: tempfile::TempDir,
    task: tokio::task::JoinHandle<()>,
    /// 控制命令出口 (F20 级联测试注入 restart;既有测试未用即自然丢弃)。
    cmd_tx: tokio::sync::mpsc::Sender<monitor_core::model::control::ControlCommand>,
}

fn service_cfg(name: &str, command: &str, args: &[&str], max_restarts: u32) -> ServiceCfg {
    ServiceCfg {
        name: name.into(),
        command: command.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        workdir: None,
        env: Default::default(),
        console: false,
        windows_service: None,
        depends_on: Vec::new(),
        restart: RestartCfg {
            min_uptime: Duration::from_secs(1),
            immediate_restart: false,
            backoff_initial: Duration::from_millis(100),
            backoff_max: Duration::from_millis(500),
            max_restarts,
            restart_window: Duration::from_secs(60),
            stop_grace: Duration::from_secs(2),
            startup_grace: Duration::from_secs(1),
            confirmations: 2,
            hung_action: Default::default(),
        },
        activate: None,
    }
}

async fn spawn_agent(services: Vec<ServiceCfg>) -> Harness {
    spawn_with_checks(services, vec![]).await
}
async fn spawn_with_checks(
    services: Vec<ServiceCfg>,
    checks: Vec<monitor_core::config::CheckCfg>,
) -> Harness {
    // Concurrent harnesses must never share a journal, even on the same clock tick.
    let tmp = tempfile::tempdir().expect("create private test journal directory");
    let cfg = Config {
        services,
        checks,
        collect: monitor_core::config::CollectCfg {
            memory_threshold_mib: Default::default(),
            interval: Duration::from_millis(200),
        },
        ..Default::default()
    };

    let counters = Arc::new(AlertCounters::default());
    let queue = AlertQueue::new(counters);
    let watched: Arc<std::sync::Mutex<Vec<monitor_core::model::ids::ProcessIdentity>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let (snap_tx, snap_rx) = watch::channel(Arc::new({
        let mut c = monitor_core::collect::create_collector();
        c.collect(&[])
    }));
    {
        let watched = watched.clone();
        std::thread::spawn(move || {
            let mut collector = monitor_core::collect::create_collector();
            loop {
                let list = watched.lock().map(|g| g.clone()).unwrap_or_default();
                let out = collector.collect(&list);
                if snap_tx.send(Arc::new(out)).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }
    let (journal_tx, journal_rx) = monitor_core::recover::journal::channel(64);
    let journal_path = tmp.path().join("journal.jsonl");
    let journal_file =
        monitor_core::recover::journal::open_writer(&journal_path).expect("open journal");
    tokio::spawn(
        monitor_core::recover::journal::run_tracked_writer_with_limit(
            journal_file,
            journal_path,
            journal_rx,
            journal_tx.counters().clone(),
            0,
        ),
    );
    let (cmd_tx, cmd_rx) = mpsc::channel(4);
    let (metrics_tx, _metrics_rx) = watch::channel(Arc::new(
        monitor_core::model::control::MetricsReport::default(),
    ));
    let (status_tx, status_rx) = watch::channel(Arc::new(StatusReport {
        started_at: SystemTime::now(),
        ready: false,
        targets: Vec::new(),
    }));
    let mut pm = ProcessManager::new();
    for s in &cfg.services {
        pm.register(s.clone());
    }
    let (config_view_tx, _config_view_rx) =
        tokio::sync::watch::channel(Arc::new(serde_json::Value::Null));
    let handles = SchedulerHandles {
        snapshot_rx: snap_rx,
        alert: queue,
        watched,
        journal_tx,
        control_rx: cmd_rx,
        status_tx: status_tx.clone(),
        metrics_tx: metrics_tx.clone(),
        pm,
        replayed: JournalState::default(),
        config_path: Default::default(),
        config_view_tx,
    };
    let task = tokio::spawn(async move {
        let _ = monitor_core::eval::run(cfg, handles).await;
    });
    Harness {
        status_rx,
        journal_dir: tmp,
        task,
        cmd_tx,
    }
}

/// 轮询 /status 直到条件满足或超时。
async fn wait_for(
    rx: &mut watch::Receiver<Arc<StatusReport>>,
    timeout: Duration,
    mut pred: impl FnMut(&StatusReport) -> bool,
) -> Arc<StatusReport> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        {
            let snap = rx.borrow().clone();
            if pred(&snap) {
                return snap;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("wait_for 超时:last = {:#?}", rx.borrow().targets);
        }
        let _ = tokio::time::timeout(Duration::from_millis(300), rx.changed()).await;
    }
}

/// ① 冷启动 spawn:/status 出现 supervise 目标且携带真实身份。
#[tokio::test(flavor = "multi_thread")]
async fn cold_start_spawns_and_reports_identity() {
    let mut h = spawn_agent(vec![service_cfg("sleeper", "/bin/sleep", &["30"], 5)]).await;
    let report = wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets.iter().any(|t| {
            t.name == "sleeper"
                && t.identity.is_some()
                && t.recovery == Some(RecoveryState::Starting)
        })
    })
    .await;
    let t = report.targets.iter().find(|t| t.name == "sleeper").unwrap();
    assert!(t.identity.unwrap().pid.0 > 1, "必须携带真实 pid");
    h.task.abort();
}

/// ② kill -9 → 确认退出后首次拉起跳过退避，获得新 PID 且 RESTARTS=1。
#[tokio::test(flavor = "multi_thread")]
async fn kill9_child_is_restarted() {
    let mut service = service_cfg("sleeper", "/bin/sleep", &["30"], 0);
    service.restart.immediate_restart = true;
    // The first confirmed exit must bypass backoff, which exceeds the test's wait.
    service.restart.backoff_initial = Duration::from_secs(30);
    service.restart.backoff_max = Duration::from_secs(30);
    let mut h = spawn_agent(vec![service]).await;
    wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets
            .iter()
            .any(|t| t.name == "sleeper" && t.identity.is_some())
    })
    .await;
    let first_pid = h.status_rx.borrow().targets[0].identity.unwrap().pid.0;

    // 模拟外部 kill -9(确定性死亡，不经 agent)
    unsafe { libc_kill(first_pid) };

    let report = wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets
            .iter()
            .any(|t| t.name == "sleeper" && t.identity.is_some_and(|i| i.pid.0 != first_pid))
    })
    .await;
    let t = report.targets.iter().find(|t| t.name == "sleeper").unwrap();
    assert_ne!(t.identity.unwrap().pid.0, first_pid, "必须拉起新进程");
    assert_eq!(t.restarts_in_window, 1, "一次确定性死亡 = 一次自动重启计数");
    let exit = t
        .service
        .as_ref()
        .unwrap()
        .last_unexpected_exit
        .as_ref()
        .unwrap();
    assert_eq!(exit.signal, Some(libc::SIGKILL));
    assert_eq!(exit.code, None);
    assert_eq!(exit.core_dumped, Some(false));
    assert_eq!(exit.identity.unwrap().pid.0, first_pid);

    // Manual replacement must neither consume the remaining budget nor
    // overwrite the earlier diagnostic, even with a 30s backoff configured.
    let second = t.identity.unwrap();
    h.cmd_tx
        .send(monitor_core::model::control::ControlCommand::Restart {
            target: "sleeper".into(),
        })
        .await
        .unwrap();
    let after = wait_for(&mut h.status_rx, Duration::from_secs(8), |r| {
        r.targets[0].identity.is_some_and(|id| id.pid != second.pid)
    })
    .await;
    assert_eq!(after.targets[0].restarts_in_window, 1);
    assert_eq!(
        after.targets[0]
            .service
            .as_ref()
            .unwrap()
            .last_unexpected_exit
            .as_ref()
            .unwrap()
            .at,
        exit.at
    );
    let replay =
        monitor_core::recover::journal::replay_checked(&h.journal_dir.path().join("journal.jsonl"))
            .unwrap();
    assert_eq!(
        replay.last_unexpected_exits["sleeper"].identity,
        exit.identity
    );
    assert_eq!(replay.restarts["sleeper"].len(), 1);
    assert_eq!(
        replay.processes["sleeper"].identity.pid,
        after.targets[0].identity.unwrap().pid
    );
    h.task.abort();
}

/// ③ crash loop(exit 23 秒退)→ 滑动窗口预算耗尽 → Fatal 闩锁。
#[tokio::test(flavor = "multi_thread")]
async fn crash_loop_latches_fatal() {
    // max_restarts=2:exit 23 快退 ×2 → Fatal
    let mut h = spawn_agent(vec![service_cfg(
        "falsey",
        "/bin/sh",
        &["-c", "exit 23"],
        2,
    )])
    .await;
    let report = wait_for(&mut h.status_rx, Duration::from_secs(20), |r| {
        r.targets
            .iter()
            .any(|t| t.name == "falsey" && t.recovery == Some(RecoveryState::Fatal))
    })
    .await;
    let t = report.targets.iter().find(|t| t.name == "falsey").unwrap();
    let service = t.service.as_ref().unwrap();
    let exit = service.last_unexpected_exit.as_ref().unwrap();
    assert_eq!(exit.code, Some(23));
    assert_eq!(t.restarts_in_window, 2);
    assert_eq!(exit.signal, None);
    assert!(service.retry_in_ms.is_none());
    assert_eq!(service.restart_limit, 2);
    assert_eq!(
        t.recovery,
        Some(RecoveryState::Fatal),
        "crash loop 必须 Fatal 闩锁"
    );
    h.task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn launch_failure_exposes_category_and_retry_without_command_or_fake_exit() {
    let mut service = service_cfg("missing", "/nonexistent/sw-private-path", &[], 3);
    service.restart.backoff_initial = Duration::from_secs(20);
    service.restart.backoff_max = Duration::from_secs(20);
    let mut h = spawn_agent(vec![service]).await;
    let report = wait_for(&mut h.status_rx, Duration::from_secs(5), |r| {
        r.targets
            .first()
            .is_some_and(|t| t.recovery == Some(RecoveryState::CrashLoop))
    })
    .await;
    let s = report.targets[0].service.as_ref().unwrap();
    assert!(s.last_unexpected_exit.is_none());
    assert_eq!(s.spawn_error.as_deref(), Some("NotFound"));
    assert!(s.retry_in_ms.is_some_and(|v| v > 0 && v <= 20000));
    assert!(
        !serde_json::to_string(&*report)
            .unwrap()
            .contains("sw-private-path")
    );
    h.task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_tcp_only_restarts_explicitly_bound_service() {
    // Reserve a port without listening so parallel tests cannot claim it.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = socket.local_addr().unwrap();
    let check = |name: &str, recover_service: Option<String>| monitor_core::config::CheckCfg {
        tls: None,
        name: name.into(),
        recover_service,
        kind: monitor_core::config::CheckKindCfg::Tcp { addr },
        interval: Duration::from_millis(250),
        timeout: Duration::from_millis(100),
    };
    let services = ["observe", "manage"]
        .map(|name| service_cfg(name, "/bin/sleep", &["15"], 5))
        .to_vec();
    let mut h = spawn_with_checks(
        services,
        vec![
            check("observe", None),
            check("network", Some("manage".into())),
        ],
    )
    .await;
    let first = wait_for(&mut h.status_rx, Duration::from_secs(5), |r| {
        r.targets.iter().filter(|t| t.identity.is_some()).count() == 2
    })
    .await;
    let id = |name: &str| {
        first
            .targets
            .iter()
            .find(|t| t.name == name && t.service.is_some())
            .unwrap()
            .identity
            .unwrap()
    };
    // A live child's provisional spawn time can be corrected on the first
    // kernel sample. Require a new PID as well as the restart budget change.
    let managed = id("manage");
    let report = wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets
            .iter()
            .any(|t| t.name == "manage" && t.identity.is_some_and(|i| i.pid != managed.pid))
    })
    .await;
    let observe = report
        .targets
        .iter()
        .find(|t| t.name == "observe" && t.service.is_some())
        .unwrap();
    assert_eq!(observe.identity.unwrap().pid, id("observe").pid);
    assert_eq!(observe.restarts_in_window, 0);
    assert_eq!(
        report
            .targets
            .iter()
            .find(|t| t.name == "manage")
            .unwrap()
            .restarts_in_window,
        1
    );
    h.task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn tracked_restart_proves_pid_change() {
    use monitor_core::model::{control::ControlCommand, operation::Operations};
    let mut h = spawn_agent(vec![service_cfg("example", "/bin/sleep", &["12"], 5)]).await;
    let before = wait_for(&mut h.status_rx, Duration::from_secs(5), |s| {
        s.targets.first().is_some_and(|t| t.identity.is_some())
    })
    .await
    .targets[0]
        .identity;
    let log = Operations::default();
    let (id, ticket) = log.begin("restart", Some("example".into())).unwrap();
    h.cmd_tx
        .send(ControlCommand::Tracked {
            ticket,
            command: Box::new(ControlCommand::Restart {
                target: "example".into(),
            }),
        })
        .await
        .unwrap();
    let report = wait_for(&mut h.status_rx, Duration::from_secs(8), |_| {
        log.lookup(&id).unwrap().state == "completed"
    })
    .await;
    let receipt = log.lookup(&id).unwrap();
    assert_eq!(receipt.before.unwrap().pid, before.unwrap().pid);
    assert_ne!(receipt.before.unwrap().pid, receipt.after.unwrap().pid);
    assert_eq!(
        receipt.after.unwrap().pid,
        report.targets[0].identity.unwrap().pid
    );
    assert_eq!(report.targets[0].restarts_in_window, 0);
    h.task.abort();
}

/// ④ 控制面 restart(P0-2 回归):优雅退出的服务在 deadline 到期后
/// **不得**被残留的强杀兜底误杀 —— 新进程必须存活超过 stop_grace。
#[tokio::test(flavor = "multi_thread")]
async fn control_restart_does_not_kill_new_process() {
    // service_cfg 自带 stop_grace=2s:kill → 自动拉活;若对运行中服务做
    // control restart,deadline(≈2s) 到期时新进程已在跑 —— 旧 bug 在此强杀新进程。
    let mut h = spawn_agent(vec![service_cfg("sleeper", "/bin/sleep", &["30"], 5)]).await;
    wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets
            .iter()
            .any(|t| t.name == "sleeper" && t.identity.is_some())
    })
    .await;
    let first_pid = h.status_rx.borrow().targets[0].identity.unwrap().pid.0;
    unsafe { libc::kill(first_pid as i32, libc::SIGKILL) };

    // 等待自动拉活 (P0-2 场景的前半段)
    let report = wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets
            .iter()
            .any(|t| t.name == "sleeper" && t.identity.is_some_and(|i| i.pid.0 != first_pid))
    })
    .await;
    let second_pid = report.targets[0].identity.unwrap().pid.0;

    // 新进程存活超过 stop_grace(2s)+ 余量：若旧 bug 存在，此窗口内被强杀
    tokio::time::sleep(Duration::from_secs(6)).await;
    let alive = h
        .status_rx
        .borrow()
        .targets
        .iter()
        .any(|t| t.name == "sleeper" && t.identity.is_some_and(|i| i.pid.0 == second_pid));
    assert!(
        alive,
        "新进程必须跨过 stop_grace deadline 存活 (不得被残留兜底强杀)"
    );
    h.task.abort();
}

/// ⑤ F20 级联闭环 (真实进程):restart db → api 计划内停止 (**不计 api 预算**)
/// → db 回 Running → api 被拉回 (新 pid) 且跨过 stop_grace 存活。
#[tokio::test(flavor = "multi_thread")]
async fn control_restart_cascades_stop_and_pullback() {
    let mut h = spawn_agent(vec![service_cfg("db", "/bin/sleep", &["30"], 5), {
        let mut api = service_cfg("api", "/bin/sleep", &["30"], 5);
        api.depends_on = vec!["db".into()];
        api
    }])
    .await;
    // 等 db/api 双 Running
    wait_for(&mut h.status_rx, Duration::from_secs(10), |r| {
        r.targets
            .iter()
            .filter(|t| t.mode == monitor_core::model::control::TargetMode::Supervise)
            .count()
            == 2
            && r.targets
                .iter()
                .all(|t| t.recovery == Some(monitor_core::model::control::RecoveryState::Running))
    })
    .await;
    let db_pid = h
        .status_rx
        .borrow()
        .targets
        .iter()
        .find(|t| t.name == "db")
        .unwrap()
        .identity
        .unwrap()
        .pid
        .0;
    let api_pid = h
        .status_rx
        .borrow()
        .targets
        .iter()
        .find(|t| t.name == "api")
        .unwrap()
        .identity
        .unwrap()
        .pid
        .0;

    // 经控制通道注入 restart db(真实 F20 路径：级联停 api → db 重启 → 拉回 api)
    h.cmd_tx
        .send(monitor_core::model::control::ControlCommand::Restart {
            target: "db".into(),
        })
        .await
        .unwrap();

    // 等 db 新 pid + api 新 pid(拉回)
    let report = wait_for(&mut h.status_rx, Duration::from_secs(15), |r| {
        let db = r.targets.iter().find(|t| t.name == "db");
        let api = r.targets.iter().find(|t| t.name == "api");
        db.is_some_and(|t| t.identity.is_some_and(|i| i.pid.0 != db_pid))
            && api.is_some_and(|t| t.identity.is_some_and(|i| i.pid.0 != api_pid))
    })
    .await;
    let api_new = report.targets.iter().find(|t| t.name == "api").unwrap();
    let db_new = report.targets.iter().find(|t| t.name == "db").unwrap();
    // 预算语义锁定 (第六轮 P3):计划内级联停止**不计 api 预算**(初始 spawn 与
    // 拉回也非自动重启)，手工重启的 db 同样不占故障预算。
    assert_eq!(
        api_new.restarts_in_window, 0,
        "计划内停止/拉回不计 api 预算"
    );
    assert_eq!(db_new.restarts_in_window, 0, "手动重启不计入预算");
    // api 跨过 stop_grace(2s) 存活拉回后的稳定期
    tokio::time::sleep(Duration::from_secs(3)).await;
    let api_alive = h.status_rx.borrow().targets.iter().any(|t| {
        t.name == "api"
            && t.identity.is_some_and(|i| i.pid.0 != api_pid)
            && t.recovery == Some(monitor_core::model::control::RecoveryState::Running)
    });
    assert!(api_alive, "拉回后的 api 必须回 Running 并稳定");
    h.task.abort();
}

/// kill -9(测试内联，避免引入 nix crate)。
unsafe fn libc_kill(pid: u32) {
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}
