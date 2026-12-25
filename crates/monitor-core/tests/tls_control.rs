//! F32 控制面 HTTPS / F38 控制面 mTLS 集成测试 (ROADMAP F32/F38 / DESIGN §9.2):
//! - 测试内用 rcgen 生成自签证书 (纯 Rust，跨平台，不依赖 openssl CLI)→
//!   `load_tls_config` + `serve` 以 TLS 监听 127.0.0.1 随机端口;
//! - `--insecure` 等价客户端 (`danger_accept_invalid_certs`,与 monitorctl
//!   `build_client(true)` 同一 reqwest rustls 配置) 经 https 可达;
//! - 默认校验客户端对自签拒信 (信任链语义);
//! - 明文 http 请求同一端口失败 (配 TLS = 纯 HTTPS，无明文降级);
//! - 坏 PEM 文件 → `load_tls_config` Err(启动装配期早退路径，退出码 2 的
//!   前置);单边 tls_cert/tls_key → Config 错误;
//! - F38:rcgen 自签 CA 同签服务端与客户端证书 → 带 `reqwest::Identity`
//!   (monitorctl `--client-cert/--client-key` 的构建路径) 的客户端 200;
//!   无客户端证书 / 坏 CA 签发的客户端证书 → TLS 握手失败;坏 CA PEM →
//!   装配期 `Err`;`reqwest::Identity::from_pem` 对 rcgen 产物可用。
//!
//! 信任锚统一走 `tls_certs_only`(reqwest 0.13，纯 rustls webpki 校验，仅
//! 本测试 CA):reqwest 0.13 的 `rustls` feature 默认经
//! rustls-platform-verifier，其 Windows 后端对 `add_root_certificate`
//! (extra-roots 专属信任引擎) 对自签 CA 不可靠 —— reqwest #2941 /
//! rustls-platform-verifier #214(0.7.0 只修了 UNTRUSTED_ROOT 回退一种
//! 形态)/ #216(open:extra-roots 无平台 CI 覆盖),表现为服务端证书
//! UnknownIssuer → mTLS 探活恒败 (Windows);macOS/Linux 不受影响。本文件
//! 不测平台信任库本身 (F32 的「默认客户端拒信」断言覆盖该语义),故测试
//! 客户端一律绕开平台验证器，行为跨平台一致。
//!
//! control/mod.rs 不可写依赖 (并行开发),ControlShared 全字段 pub，测试自装配。

#![cfg(all(feature = "control-http", feature = "http-client"))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use monitor_core::collect::{Collector, StubCollector};
use monitor_core::control::{ControlShared, load_tls_config, serve};
use monitor_core::model::control::{MetricsReport, StatusReport};
use tokio::sync::{mpsc, watch};

/// 自签证书生成 (测试专用):rcgen `generate_simple_self_signed`,PEM 落盘
/// 临时目录，返回 (cert, key) 路径。
fn write_self_signed(dir: &Path) -> (PathBuf, PathBuf) {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into(), "localhost".into()])
        .expect("rcgen self-signed generation");
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.cert.pem()).unwrap();
    std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();
    (cert_path, key_path)
}

/// F38:自签测试 CA(rcgen `IsCa::Ca` + Unconstrained 约束),返回 (CA 证书
/// PEM,Issuer —— 供 [`issue_leaf`] 签发 leaf)。`params.self_signed(&key)`
/// 先借 key 签根证书，再 move key 进 Issuer(Issuer 只取 DN/key_id/key_usage,
/// 与证书对象解耦)。
fn test_ca() -> (String, rcgen::Issuer<'static, rcgen::KeyPair>) {
    let mut params =
        rcgen::CertificateParams::new(vec!["service-watch test ca".into()]).expect("ca params");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let key = rcgen::KeyPair::generate().expect("ca keypair");
    let cert_pem = params.self_signed(&key).expect("self-signed CA").pem();
    let issuer = rcgen::Issuer::new(params, key);
    (cert_pem, issuer)
}

/// F38:用 CA 签发 leaf 证书并落盘，返回 (cert, key) 路径。`san` 可为 DNS 名
/// 或 IP(rcgen 按 `IpAddr` 解析自动选择 SAN 类型;服务端 leaf 传 `127.0.0.1`,
/// 客户端 leaf 传任意 DNS 名即可 —— 服务端校验客户端证书不比对 SAN)。
fn issue_leaf(
    dir: &Path,
    name: &str,
    san: &str,
    issuer: &rcgen::Issuer<'_, rcgen::KeyPair>,
) -> (PathBuf, PathBuf) {
    let params = rcgen::CertificateParams::new(vec![san.into()]).expect("leaf params");
    let key = rcgen::KeyPair::generate().expect("leaf keypair");
    let cert = params
        .signed_by(&key, issuer)
        .expect("CA-signed leaf certificate");
    let cert_path = dir.join(format!("{name}-cert.pem"));
    let key_path = dir.join(format!("{name}-key.pem"));
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    (cert_path, key_path)
}

/// 唯一临时目录 (pid + 纳秒防并行碰撞，与既有测试同口径)。
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sw-tls-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 构造最小 ControlShared(与 control/mod.rs 单测同装配;token 未配置)。
fn shared_for_test() -> Arc<ControlShared> {
    let (_status_tx, status_rx) = watch::channel(Arc::new(StatusReport {
        started_at: SystemTime::now(),
        ready: true,
        targets: Vec::new(),
    }));
    let (_metrics_tx, metrics_rx) = watch::channel(Arc::new(MetricsReport::default()));
    let initial = Arc::new(StubCollector::default().collect(&[]));
    let (_snapshot_tx, snapshot_rx) = watch::channel(initial);
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    Arc::new(ControlShared {
        operations: Default::default(),
        started_at: SystemTime::now(),
        ready: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        status_rx,
        metrics_rx,
        snapshot_rx,
        cmd_tx,
        alert_counters: Arc::new(monitor_core::alert::AlertCounters::default()),
        token: None,
        journal_path: PathBuf::from("journal.jsonl"),
        // F33 字段 (并行接线):本文件不覆盖 /v1/config,watch 初始 Null。
        config_view: {
            let (_tx, rx) = tokio::sync::watch::channel(Arc::new(serde_json::Value::Null));
            rx
        },
    })
}

/// `--insecure` 等价测试客户端：跳过证书校验 (自签场景，mirror monitorctl)。
fn insecure_client() -> reqwest::Client {
    reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap()
}

/// 起 TLS 服务并返回 base url:`serve` 自行 bind，与首个请求存在竞态 ——
/// 先占随机端口探位再放手，https /health 轮询重试 (bind 被抢则换端口重来，
/// /health 免鉴权恒 200，与 tests/status_page.rs 同一口径)。
/// F38:`client_ca = Some` 时装配 mTLS(握手要求客户端证书),探活也改用
/// 带 CA 信任 + 客户端证书的请求 (无证书客户端进不来，/health 不再是探位
/// 信号 —— 探位与断言用同一把「钥匙」)。
async fn spawn_tls_server(
    shared: Arc<ControlShared>,
    cert: &Path,
    key: &Path,
    client_ca: Option<&Path>,
    probe_client: Option<reqwest::Client>,
) -> String {
    let tls = load_tls_config(Some(cert), Some(key), client_ca)
        .await
        .expect("tls material must load")
        .expect("cert/key pair given");
    for _ in 0..10 {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let handle = {
            let shared = shared.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                let _ = serve(addr, shared, Some(tls)).await;
            })
        };
        for _ in 0..50 {
            let healthy = match &probe_client {
                // mTLS:探活请求自身带客户端证书。
                Some(client) => client
                    .get(format!("https://{addr}/health"))
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false),
                // 纯 HTTPS (F32):insecure 客户端即可。
                None => insecure_client()
                    .get(format!("https://{addr}/health"))
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false),
            };
            if healthy {
                return format!("https://{addr}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.abort();
    }
    panic!("failed to start TLS control plane after 10 attempts");
}

/// 主链路 (F32 验收):自签证书起服务 → 跳校验客户端 https 可达 (/health 与
/// 受保护端点 /status);默认校验客户端对自签拒信 (信任链);明文 http 同
/// 端口不可达 (纯 HTTPS，无明文降级)。
#[tokio::test]
async fn tls_serves_https_and_rejects_plain_http() {
    let dir = temp_dir("serve");
    let (cert, key) = write_self_signed(&dir);
    let base = spawn_tls_server(shared_for_test(), &cert, &key, None, None).await;

    // --insecure 等价：跳过校验 → https /health 200(浅存活，空体)
    let resp = insecure_client()
        .get(format!("{base}/health"))
        .send()
        .await
        .expect("https with insecure client must reach");
    assert_eq!(resp.status().as_u16(), 200);

    // 受保护端点同样经 TLS 可达 (GET /status;未配置 token → 200)
    let resp = insecure_client()
        .get(format!("{base}/status"))
        .send()
        .await
        .expect("https /status must reach");
    assert_eq!(resp.status().as_u16(), 200);

    // 默认校验客户端：自签不在信任链 → 证书错误 (诚实拒信，不静默放行)
    assert!(
        reqwest::get(&base).await.is_err(),
        "default client must reject self-signed cert"
    );

    // 明文 http 打 TLS 端口：服务端在握手层回 alert → 连接错误 (无降级);
    // 有界等待，防异常路径挂死测试。
    let http_base = base.replacen("https://", "http://", 1);
    let attempt = tokio::time::timeout(
        Duration::from_secs(5),
        reqwest::get(format!("{http_base}/health")),
    )
    .await
    .expect("plain http attempt must not hang");
    assert!(attempt.is_err(), "plain http must fail against TLS port");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 坏 PEM(垃圾内容)→ `load_tls_config` Err(对应 runtime 装配期早退、
/// 退出码 2);错误信息不含文件内容 —— 仅路径与解析原因 (私钥纪律)。
#[tokio::test]
async fn bad_pem_rejected_at_load() {
    let dir = temp_dir("badpem");
    let cert_content = "not a pem at all\n";
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert_content).unwrap();
    std::fs::write(
        &key_path,
        "-----BEGIN PRIVATE KEY-----\ngarbage\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();

    let err = load_tls_config(Some(&cert_path), Some(&key_path), None)
        .await
        .expect_err("garbage pem must fail to load");
    let msg = err.to_string();
    assert!(
        msg.starts_with("control error: control tls load failed"),
        "错误带 control 来源前缀:{msg}"
    );
    assert!(!msg.contains(cert_content), "错误不得回显文件内容:{msg}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 成对校验兜底：单边有值 (程序化构造绕过 config validate)→ Err(Config);
/// 双 None → Ok(None)(纯 HTTP 现状，serve 走 axum::serve 零改动路径)。
/// F38:`client_ca` 脱离 tls_cert/tls_key 单配同样拒绝 (Config)。
#[tokio::test]
async fn tls_paths_must_be_paired() {
    let dir = temp_dir("pair");
    let (cert, _key) = write_self_signed(&dir);

    let err = load_tls_config(Some(&cert), None, None)
        .await
        .expect_err("single-sided tls config must be rejected");
    assert!(
        matches!(err, monitor_core::error::CoreError::Config(_)),
        "单边配置应报 Config 错误:{err}"
    );
    assert!(
        load_tls_config(None, Some(&cert), None).await.is_err(),
        "另一单边组合同样拒绝"
    );
    assert!(
        load_tls_config(None, None, None).await.unwrap().is_none(),
        "双 None = 纯 HTTP(现状)"
    );
    assert!(
        load_tls_config(None, None, Some(&cert)).await.is_err(),
        "client_ca_cert 脱离 HTTPS 单配 → Config 错误"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F38 主链路：测试 CA 同签服务端与客户端证书 →
/// ① 带 `reqwest::Identity` + CA 信任的客户端 (monitorctl
///    `--client-cert/--client-key` 同一构建 API) 经 mTLS 到 /health 200;
/// ② 不带客户端证书 (信任服务端 CA)→ TLS 握手失败 (服务端要求证书，
///    无 HTTP 层交互);
/// ③ 坏 CA(另一自签 CA) 签发的客户端证书 → 握手失败 (不可信证书拒绝);
/// ④ 服务端对 /status 同样可达 (mTLS 不改变端点语义，鉴权仍在 HTTP 层);
///    --insecure + Identity 组合仍成功 (P3:跳过服务端校验与携带客户端
///    证书正交，monitorctl 实际用法);
/// ⑤ 错误信任锚 (rogue CA)→ 服务端证书校验拒绝 (tls_certs_only 真实
///    执行 webpki 校验，非跳过)。
#[tokio::test]
async fn mtls_client_cert_required_and_untrusted_rejected() {
    let dir = temp_dir("mtls");
    let (ca_pem, issuer) = test_ca();
    let ca_path = dir.join("ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();

    // 服务端 leaf:SAN = 127.0.0.1(客户端按 IP URL 连接，webpki 校验 IP SAN)。
    let (server_cert, server_key) = issue_leaf(&dir, "server", "127.0.0.1", &issuer);
    // 客户端 leaf(SAN 任意) 与坏 CA 签发的客户端 leaf。
    let (client_cert, client_key) = issue_leaf(&dir, "client", "monitorctl-client", &issuer);
    let (rogue_ca_pem, rogue_issuer) = test_ca();
    let (rogue_cert, rogue_key) = issue_leaf(&dir, "rogue", "rogue-client", &rogue_issuer);

    // 良性客户端：信任 CA + 客户端证书 (Identity 构建 mirror monitorctl:
    // 证书 + 私钥 PEM 拼接 → Identity::from_pem)。信任锚 `tls_certs_only`
    // (见文件头「Windows 平台验证器」注):仅本测试 CA，纯 rustls webpki
    // 校验，跨平台一致。
    let ca_cert = reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap();
    let mut identity_pem = std::fs::read(&client_cert).unwrap();
    identity_pem.extend_from_slice(&std::fs::read(&client_key).unwrap());
    let trusted = reqwest::Client::builder()
        .tls_certs_only([ca_cert.clone()])
        .identity(reqwest::Identity::from_pem(&identity_pem).unwrap())
        .build()
        .unwrap();

    let base = spawn_tls_server(
        shared_for_test(),
        &server_cert,
        &server_key,
        Some(&ca_path),
        Some(trusted.clone()),
    )
    .await;

    // ① 良性客户端 → /health 200(浅存活，空体)
    let resp = trusted
        .get(format!("{base}/health"))
        .send()
        .await
        .expect("mTLS client with trusted certificate must reach");
    assert_eq!(resp.status().as_u16(), 200);

    // ④ /status 同样可达:mTLS 在 TLS 层，不改变 HTTP 端点语义
    let resp = trusted
        .get(format!("{base}/status"))
        .send()
        .await
        .expect("mTLS client must reach protected endpoint");
    assert_eq!(resp.status().as_u16(), 200);

    // ② 无客户端证书：信任服务端 CA 但不带 Identity → 握手被服务端拒绝
    // (certificate_required alert → 连接错误;有界等待防异常路径挂死)。
    // tls_certs_only:客户端先通过服务端证书校验，随后的失败必然来自服务端
    // 的「要求客户端证书」拒绝 —— 断言语义在 Windows 上同样成立 (否则会被
    // 平台验证器先拒，撞进同错误类别)。
    let anon = reqwest::Client::builder()
        .tls_certs_only([ca_cert.clone()])
        .build()
        .unwrap();
    let attempt = tokio::time::timeout(Duration::from_secs(5), anon.get(&base).send()).await;
    // P3(第十四轮验证):区分超时与 TLS 拒绝 —— 服务器把无证书连接挂死
    // 而非发 alert 的回归不得假绿 (timeout err 不通过)。
    match attempt {
        Err(_) => panic!("handshake hung instead of being rejected with a TLS alert"),
        Ok(Err(e)) => assert!(
            e.is_connect() || e.is_request(),
            "expected a connect/TLS-level rejection, got: {e}"
        ),
        Ok(Ok(resp)) => panic!("anon client unexpectedly got a response: {}", resp.status()),
    }

    // ③ 坏 CA 签发的客户端证书：另一自签 CA 不在信任锚 → 握手拒绝
    let mut rogue_pem = std::fs::read(&rogue_cert).unwrap();
    rogue_pem.extend_from_slice(&std::fs::read(&rogue_key).unwrap());
    let rogue = reqwest::Client::builder()
        .tls_certs_only([ca_cert.clone()])
        .identity(reqwest::Identity::from_pem(&rogue_pem).unwrap())
        .build()
        .unwrap();
    let attempt = tokio::time::timeout(Duration::from_secs(5), rogue.get(&base).send()).await;
    match attempt {
        Err(_) => panic!("rogue-client handshake hung instead of being rejected"),
        Ok(Err(e)) => assert!(
            e.is_connect() || e.is_request(),
            "expected a connect/TLS-level rejection, got: {e}"
        ),
        Ok(Ok(resp)) => panic!(
            "rogue client unexpectedly got a response: {}",
            resp.status()
        ),
    }

    // ④ P3(第十四轮验证):--insecure(跳过服务端证书校验) 与客户端证书
    // 正交 —— danger_accept_invalid_certs(true) + Identity 组合必须仍携带
    // 客户端证书并成功 (自签服务端 + mTLS 场景，monitorctl 实际用法)。
    let combo = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .identity(reqwest::Identity::from_pem(&identity_pem).unwrap())
        .build()
        .unwrap();
    let resp = tokio::time::timeout(Duration::from_secs(5), combo.get(&base).send())
        .await
        .expect("insecure+mTLS handshake must not hang")
        .expect("insecure+mTLS request must succeed");
    assert_eq!(resp.status().as_u16(), 200);

    // ⑤ 信任锚真实生效:tls_certs_only 换成 rogue CA(与测试 CA 无链)→
    // 服务端证书校验失败 (连接错误)—— 证明 ① 的 200 不以「跳过校验」为
    // 代价 (平台验证器之外的自定义信任锚路径同样执行 webpki 校验)。
    let rogue_anchor = reqwest::Client::builder()
        .tls_certs_only([reqwest::Certificate::from_pem(rogue_ca_pem.as_bytes()).unwrap()])
        .identity(reqwest::Identity::from_pem(&identity_pem).unwrap())
        .build()
        .unwrap();
    let attempt =
        tokio::time::timeout(Duration::from_secs(5), rogue_anchor.get(&base).send()).await;
    match attempt {
        Err(_) => panic!("wrong-anchor handshake hung instead of being rejected"),
        Ok(Err(e)) => assert!(
            e.is_connect() || e.is_request(),
            "expected server-cert rejection with wrong trust anchor, got: {e}"
        ),
        Ok(Ok(resp)) => panic!(
            "client with wrong trust anchor unexpectedly got a response: {}",
            resp.status()
        ),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// F38:坏 CA 材料 → 装配期 `Err`(与 F32 坏服务端证书同列早退):
/// 垃圾 PEM / 空文件 (无证书段);错误含路径、不含文件内容。
#[tokio::test]
async fn bad_client_ca_rejected_at_load() {
    let dir = temp_dir("badca");
    let (server_cert, server_key) = write_self_signed(&dir);

    let garbage_ca = dir.join("ca-garbage.pem");
    std::fs::write(&garbage_ca, "definitely not a pem\n").unwrap();
    let err = load_tls_config(Some(&server_cert), Some(&server_key), Some(&garbage_ca))
        .await
        .expect_err("garbage CA must fail at load");
    let msg = err.to_string();
    assert!(msg.contains("ca-garbage.pem"), "错误带 CA 路径上下文:{msg}");
    assert!(!msg.contains("definitely"), "错误不得回显文件内容:{msg}");

    let empty_ca = dir.join("ca-empty.pem");
    std::fs::write(&empty_ca, "").unwrap();
    let err = load_tls_config(Some(&server_cert), Some(&server_key), Some(&empty_ca))
        .await
        .expect_err("empty CA must fail at load");
    assert!(
        err.to_string().contains("no certificate"),
        "空 CA 报「无证书」:{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F38 monitorctl Identity 构建路径 (单元级):`reqwest::Identity::from_pem`
/// 对 rcgen 产物 (leaf 证书 PEM + PKCS#8 私钥 PEM 拼接) 可用;坏 PEM 拒绝。
/// monitorctl 无 rcgen dev 依赖，此测试在 monitor-core 侧覆盖同一 API
/// (`build_client` → `Identity::from_pem`)。
#[test]
fn reqwest_identity_accepts_rcgen_pem() {
    let (_ca_pem, issuer) = test_ca();
    let params = rcgen::CertificateParams::new(vec!["monitorctl-client".into()]).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = params.signed_by(&key, &issuer).unwrap();

    // 证书 + 私钥拼接 (monitorctl resolve_client_identity 同口径)。
    let mut pem = cert.pem().into_bytes();
    pem.extend_from_slice(key.serialize_pem().as_bytes());
    reqwest::Identity::from_pem(&pem).expect("rcgen PEM product must build an Identity");

    // 垃圾 PEM → Err(不 panic)
    assert!(reqwest::Identity::from_pem(b"not a pem\n").is_err());
}

/// runtime 装配期早退 (F32 验收「加载坏密钥启动失败」):坏 PEM → `run()`
/// 返回 Err 且**不创建 data_dir**(TLS 加载与端口 bind 同列早失败点，先于
/// journal/data_dir 装配);main 对 Err 的既有映射即退出码 2(monitor-agent
/// main.rs:`Err(e)` → `process::exit(2)`,本测试验证 Err 路径本体)。
#[tokio::test]
async fn runtime_fails_fast_on_bad_tls_material() {
    let dir = temp_dir("runbad");
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, "not a pem at all\n").unwrap();
    std::fs::write(&key_path, "garbage key bytes\n").unwrap();

    let mut cfg = monitor_core::config::Config::from_toml_str("").unwrap();
    cfg.control.listen = "127.0.0.1:0".parse().unwrap();
    cfg.control.tls_cert = Some(cert_path);
    cfg.control.tls_key = Some(key_path);
    let data_dir = std::env::temp_dir().join(format!(
        "sw-tls-rundata-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&data_dir);
    cfg.agent.data_dir = data_dir.clone();

    let result = monitor_core::runtime::run(cfg).await;
    assert!(result.is_err(), "bad TLS material must fail startup");
    assert!(!data_dir.exists(), "失败早退不得创建 data_dir");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "server")]
#[test]
fn fleet_tls_configuration_is_strict_and_node_scoped() {
    use monitor_core::server::Server;
    let dir = tempfile::tempdir().unwrap();
    let (ca, issuer) = test_ca();
    let root = dir.path().join("ca.pem");
    std::fs::write(&root, ca).unwrap();
    let (cert, key) = issue_leaf(dir.path(), "server", "127.0.0.1", &issuer);
    let (client, private) = issue_leaf(dir.path(), "client", "operator", &issuer);
    let tls = format!("tls_cert={cert:?}\ntls_key={key:?}\nclient_ca_cert={root:?}");
    let node = "[[nodes]]\nname='edge'\nurl='https://127.0.0.1'";
    let id = format!("tls={{ca_cert={root:?},client_cert={client:?},client_key={private:?}}}");
    Server::from_toml(&format!("{tls}\n{node}\n{id}")).unwrap();
    for invalid in [
        format!("tls_cert={cert:?}"),
        format!("client_ca_cert={root:?}"),
        format!("tls_cert={cert:?}\ntls_key={private:?}"),
        format!("{node}\ntls={{client_cert={client:?}}}"),
        format!("{node}\ntls={{client_cert={client:?},client_key={key:?}}}"),
        format!("{}\n{id}", node.replace("https:", "http:")),
        format!("{node}\ntls={{ca_cert={private:?}}}"),
        format!("{node}\ntls={{}}"),
    ] {
        assert!(Server::from_toml(&invalid).is_err(), "accepted {invalid}");
    }
}

#[cfg(any(feature = "server", feature = "updater"))]
fn client_for(base: &str, ca: &Path, identity: Option<(&Path, &Path)>) -> reqwest::Client {
    monitor_core::tls::ClientTls {
        ca_cert: Some(ca.into()),
        client_cert: identity.map(|(cert, _)| cert.into()),
        client_key: identity.map(|(_, key)| key.into()),
    }
    .client(
        &base.parse().unwrap(),
        reqwest::Client::builder().timeout(Duration::from_secs(3)),
    )
    .unwrap()
}

#[cfg(any(feature = "server", feature = "updater"))]
async fn ready(client: &reqwest::Client, url: &str) {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if client
                .get(url)
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("TLS listener not ready");
}

#[cfg(feature = "server")]
#[tokio::test]
async fn fleet_one_way_tls_rejects_cleartext_and_untrusted_roots() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = write_self_signed(dir.path());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = monitor_core::server::Server::from_toml(&format!(
        "listen='{addr}'\ntls_cert={cert:?}\ntls_key={key:?}"
    ))
    .unwrap();
    drop(listener);
    let task = tokio::spawn(server.run());
    let url = format!("https://{addr}/health");
    let trusted = client_for(&url, &cert, None);
    ready(&trusted, &url).await;
    let other = dir.path().join("other.pem");
    std::fs::write(&other, test_ca().0).unwrap();
    #[cfg(feature = "probe-http")]
    {
        use monitor_core::eval::check::{ProbeCtx, ProbeResult, execute};
        let wrong = client_for(&url, &other, None);
        let cfg = monitor_core::config::Config::from_toml_str(&format!(
            "[[check]]\nname='tls'\nkind='http'\nurl='{url}'"
        ))
        .unwrap();
        let result = execute(
            &cfg.checks[0],
            ProbeCtx {
                http: Some(&wrong),
                process_snapshot: None,
                expected_identity: None,
            },
        )
        .await;
        assert!(
            matches!(result, ProbeResult::Unavailable { .. }),
            "{result:?}"
        );
    }
    assert!(
        client_for(&url, &other, None)
            .get(&url)
            .send()
            .await
            .is_err()
    );
    assert!(
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .is_err()
    );
    task.abort();
}

#[cfg(all(
    feature = "server",
    feature = "probe-http",
    feature = "collect-sysinfo"
))]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn fleet_mtls_pull_push_check_and_review_use_separate_identities() {
    use monitor_core::{config::Config, runtime, server::Server};
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let (agent_root, agent_issuer) = test_ca();
    let (fleet_root, fleet_issuer) = test_ca();
    let agent_ca = path.join("agent-ca.pem");
    let fleet_ca = path.join("fleet-ca.pem");
    std::fs::write(&agent_ca, agent_root).unwrap();
    std::fs::write(&fleet_ca, fleet_root).unwrap();
    let (ac, ak) = issue_leaf(path, "agent", "127.0.0.1", &agent_issuer);
    let (fc, fk) = issue_leaf(path, "fleet", "127.0.0.1", &fleet_issuer);
    let (pull_cert, pull_key) = issue_leaf(path, "pull", "poller", &agent_issuer);
    let (push_cert, push_key) = issue_leaf(path, "push", "sender", &fleet_issuer);
    let (operator_cert, operator_key) = issue_leaf(path, "operator", "viewer", &fleet_issuer);
    let pull_tls =
        format!("{{ca_cert={agent_ca:?},client_cert={pull_cert:?},client_key={pull_key:?}}}");
    let push_tls =
        format!("{{ca_cert={fleet_ca:?},client_cert={push_cert:?},client_key={push_key:?}}}");
    let first = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let second = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a = first.local_addr().unwrap();
    let b = second.local_addr().unwrap();
    let server_url = format!("https://{b}");
    let agent_url = format!("https://{a}");
    let token = env!("CARGO_PKG_VERSION");
    let operator = env!("CARGO_PKG_NAME");
    let audit = path.join("audit.jsonl");
    let server = Server::from_toml(&format!(
        r#"
        listen="{b}"
        interval_secs=2
        tls_cert={fc:?}
        tls_key={fk:?}
        client_ca_cert={fleet_ca:?}
        audit_path={audit:?}
        [[users]]
        name="admin"
        role="admin"
        token_env="CARGO_PKG_NAME"
        [[nodes]]
        name="good"
        url="{agent_url}"
        token_env="CARGO_PKG_VERSION"
        managed=true
        tls={pull_tls}
        [[nodes]]
        name="absent"
        url="{agent_url}"
        token_env="CARGO_PKG_VERSION"
        tls={{ca_cert={agent_ca:?}}}
        [[nodes]]
        name="bad-token"
        url="{agent_url}"
        token_env="CARGO_PKG_NAME"
        tls={pull_tls}
        [[nodes]]
        name="pushed"
        push_secret_env="CARGO_PKG_LICENSE"
    "#
    ))
    .unwrap();
    let config = format!(
        r#"
        [agent]
        data_dir={path:?}
        [control]
        enabled=true
        listen="{a}"
        token="{token}"
        tls_cert={ac:?}
        tls_key={ak:?}
        client_ca_cert={agent_ca:?}
        [collect]
        interval="500ms"
        [metrics]
        enabled=true
        interval="1s"
        timeout="800ms"
        secret="{}"
        url="{server_url}/v1/heartbeat/pushed"
        tls={push_tls}
        [[check]]
        name="probe"
        kind="http"
        interval="1s"
        timeout="800ms"
        url="{server_url}/health"
        tls={push_tls}
    "#,
        env!("CARGO_PKG_LICENSE")
    );
    let cfg = Config::from_toml_str(&config).unwrap();
    cfg.check_tls().unwrap();
    let config_path = path.join("agent.toml");
    std::fs::write(&config_path, &config).unwrap();
    let client = client_for(
        &server_url,
        &fleet_ca,
        Some((&operator_cert, &operator_key)),
    );
    drop(second);
    let fleet = tokio::spawn(server.run());
    ready(&client, &format!("{server_url}/health")).await;
    let nodes = format!("{server_url}/v1/nodes");
    assert!(
        client_for(&nodes, &fleet_ca, None)
            .get(&nodes)
            .bearer_auth(operator)
            .send()
            .await
            .is_err()
    );
    assert!(
        client_for(&nodes, &fleet_ca, Some((&pull_cert, &pull_key)))
            .get(&nodes)
            .bearer_auth(operator)
            .send()
            .await
            .is_err()
    );
    assert_eq!(client.get(&nodes).send().await.unwrap().status(), 401);
    drop(first);
    let agent = tokio::spawn(runtime::run_with_config(cfg, Some(config_path.clone())));
    let api = client_for(&agent_url, &agent_ca, Some((&pull_cert, &pull_key)));
    ready(&api, &format!("{agent_url}/health")).await;
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let rows = client
                .get(&nodes)
                .bearer_auth(operator)
                .send()
                .await
                .unwrap()
                .json::<Vec<Value>>()
                .await
                .unwrap();
            if rows.len() == 4
                && rows
                    .iter()
                    .any(|r| r["name"] == "good" && r["state"] == "online")
            {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap();
    for node in observed {
        match node["name"].as_str().unwrap() {
            "absent" => assert_eq!(node["state"], "offline"),
            "bad-token" => assert_eq!(node["error"], "unauthorized"),
            "pushed" | "good" => assert_eq!(node["state"], "online"),
            _ => panic!("unexpected node"),
        }
    }
    let run_check = || async {
        let response = client
            .post(format!("{server_url}/v1/actions"))
            .bearer_auth(operator)
            .json(&json!({"action":"check","target":"probe","nodes":["good"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let id = response.headers()["x-batch-id"]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(response.json::<Value>().await.unwrap()["good"], "queued");
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let review = client
                    .post(format!("{server_url}/v1/actions/{id}/review"))
                    .bearer_auth(operator)
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                let outcome = &review["results"]["good"];
                if outcome["result"] == "completed" {
                    assert_eq!(outcome["evidence"]["checks_ok"], true);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        })
        .await
        .unwrap();
    };
    run_check().await;
    // Reject invalid replacement credentials before changing the active probe.
    std::fs::write(
        &config_path,
        config.replace("push-key.pem", "missing-key.pem"),
    )
    .unwrap();
    let resp = api
        .post(format!("{agent_url}/v1/reload"))
        .bearer_auth(token)
        .header("x-track-operation", "true")
        .send()
        .await
        .unwrap();
    let id = resp.headers()["x-operation-id"].to_str().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result = api
                .get(format!("{agent_url}/v1/operations/{id}"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            if result["state"] == "rejected" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await
    .unwrap();
    run_check().await;
    runtime::request_shutdown();
    tokio::time::timeout(Duration::from_secs(5), agent)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    fleet.abort();
}

#[cfg(feature = "updater")]
#[tokio::test]
async fn updater_requires_an_authorized_tls_peer_before_exposing_release_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let (root, issuer) = test_ca();
    let ca = path.join("ca.pem");
    std::fs::write(&ca, root).unwrap();
    let (cert, key) = issue_leaf(path, "listener", "127.0.0.1", &issuer);
    let (client_cert, client_key) = issue_leaf(path, "operator", "operator", &issuer);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let agent = path.join(if cfg!(windows) {
        "monitor-agent.exe"
    } else {
        "monitor-agent"
    });
    std::fs::write(&agent, "fixture; never executed").unwrap();
    let config = path.join("updater.toml");
    let text = format!(
        r#"
        agent={agent:?}
        agent_config={config:?}
        control="https://127.0.0.1:9170"
        listen="{address}"
        updater_token_env="CARGO_PKG_NAME"
        tls_cert={cert:?}
        tls_key={key:?}
        client_ca_cert={ca:?}
        control_tls={{ca_cert={ca:?},client_cert={client_cert:?},client_key={client_key:?}}}
        download_tls={{ca_cert={ca:?}}}
        [source]
        kind="direct"
        url="https://127.0.0.1:1234/package"
        version="1.0.0"
        sha256="{}"
    "#,
        "0".repeat(64)
    );
    std::fs::write(
        &config,
        text.replace("https://127.0.0.1:9170", "http://127.0.0.1:9170"),
    )
    .unwrap();
    assert!(monitor_core::updater::Updater::load(&config).is_err());
    std::fs::write(&config, text).unwrap();
    let updater = monitor_core::updater::Updater::load(&config).unwrap();
    drop(listener);
    let task = tokio::spawn(updater.serve());
    let url = format!("https://{address}/v1/release");
    let client = client_for(&url, &ca, Some((&client_cert, &client_key)));
    let response = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(r) = client
                .get(&url)
                .bearer_auth(env!("CARGO_PKG_NAME"))
                .send()
                .await
            {
                break r;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap(), "1.0.0");
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    assert!(
        client_for(&url, &ca, None)
            .get(&url)
            .bearer_auth(env!("CARGO_PKG_NAME"))
            .send()
            .await
            .is_err()
    );
    task.abort();
    let _ = task.await;
}

#[cfg(feature = "probe-http")]
#[test]
fn agent_rejects_tls_without_the_right_transport() {
    for invalid in [
        "[[check]]\nname='x'\nkind='http'\nurl='http://localhost'\ntls={ca_cert='root.pem'}",
        "[[check]]\nname='x'\nkind='tcp'\naddr='127.0.0.1:80'\ntls={ca_cert='root.pem'}",
        "[alert]\nwebhook_url='https://localhost'\ntls={client_key='key.pem'}",
        "[alert]\ndeadman_tls={ca_cert='root.pem'}",
        "[[alert.routes]]\nmatch='*'\nurl='http://localhost'\ntls={ca_cert='root.pem'}",
        "[metrics]\ntls={ca_cert='root.pem'}",
        "[[service]]\nname='x'\ncommand='unused'\n[service.activate]\ncommand='unused'\ntls={ca_cert='root.pem'}",
    ] {
        assert!(
            monitor_core::config::Config::from_toml_str(invalid).is_err(),
            "accepted {invalid}"
        );
    }
}
