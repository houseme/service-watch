//! Webhook 通知器 (feature `notify-webhook`)。支持 JSON、Slack 和飞书。
//! 格式枚举统一定义在 `crate::config::WebhookFormat`(配置层的单一事实源)。
//!
//! F29:JSON 和 Slack 配置 HMAC-SHA256 密钥后，每次投递附
//! `X-Service-Watch-Signature: sha256=<hex 小写>` 头，签名对象为**实际发送的
//! body 字节**(slack/json 两格式与 spool 重放同走 [`crate::alert::Notifier::notify`]
//! 路径，天然覆盖)。签名随 `notify-webhook` feature 门控，无独立降级路径;
//! 密钥与签名值都不进日志/审计。
//! 飞书在 JSON 内携带 `timestamp` 和 `sign`，投递成功还须校验响应 `code`。
//! F34:签名实现 (头名/`signature_hex`) 已下沉 [`super::signature`] 共享层
//! (门控放宽为 http-client，指标推送复用同一口径) —— 本文件只引用，行为零变化。
//!
//! F37:自定义投递头。构造期接收 `BTreeMap<String, String>`（全局 `[alert] headers`
//! 或路由合并表 —— 合并语义「路由级同名键覆盖全局」在 runtime 装配侧解析），
//! notify() 时**全部**叠加到请求。语义与边界：
//! - 自定义头叠加在**签名头之外** —— 两类头独立共存：签名头 (F29) 总是附加，
//!   不因同名自定义头而丢弃；若自定义了保留头名 `X-Service-Watch-Signature`，
//!   reqwest 侧 append 会产生两个同名头（多数接收端取第一个或拒绝）——
//!   **不要自定义保留头**（doc 级约定，不做代码强拒）；
//! - 构造期一次性把名/值转换为 `HeaderName`/`HeaderValue`；注入面校验的权威
//!   在 config 层（RFC 7230 token、值非空且无 CR/LF/控制字符），此处只兜底
//!   库调用方直构 —— 非法项 WARN 丢弃（日志只含头名；头值可能是敏感 token，
//!   永不落日志，与 F29 密钥纪律同口径）；
//! - slack/json 两格式与 spool 重放同走 [`crate::alert::Notifier::notify`]
//!   路径，自定义头天然全覆盖。

use async_trait::async_trait;
use std::time::Duration;

use crate::config::WebhookFormat;
use crate::error::{CoreError, Result};
use crate::model::alert::{AlertEvent, Category, RECOVER_CHECK, Severity};

// Only the status code from the bot's JSON acknowledgement is needed.
const MAX_FEISHU_RESPONSE_BYTES: usize = 64 * 1024;

// Use the event clock even when a spooled message is delivered much later.
fn feishu_event_time(at: std::time::SystemTime) -> String {
    let Ok(timestamp) = jiff::Timestamp::try_from(at) else {
        return "未知".into();
    };
    jiff::tz::Offset::constant(8)
        .to_datetime(timestamp)
        .strftime("%F %T (UTC+08:00)")
        .to_string()
}

#[derive(serde::Deserialize)]
struct FeishuResponse {
    code: i64,
}

#[cfg(feature = "notify-webhook")]
fn feishu_signature(timestamp: &str, secret: &str) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let key = format!("{timestamp}\n{secret}");
    STANDARD.encode(super::signature::hmac_sha256(key.as_bytes(), b""))
}

pub struct WebhookNotifier {
    url: url::Url,
    format: WebhookFormat,
    timeout: Duration,
    client: reqwest::Client,
    /// F29:可选 HMAC-SHA256 签名密钥 (路由级覆盖全局的解析在 runtime 装配侧)。
    secret: Option<String>,
    /// F37:自定义投递头（构造期已转换为合法 header 名/值；非法项已 WARN 丢弃，
    /// 值不落任何日志）。
    headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
}

impl WebhookNotifier {
    pub fn new(
        url: url::Url,
        format: WebhookFormat,
        timeout: Duration,
        secret: Option<String>,
        headers: std::collections::BTreeMap<String, String>,
    ) -> Result<Self> {
        Self::with_client(url, format, timeout, secret, headers, None)
    }

    pub(crate) fn with_client(
        url: url::Url,
        format: WebhookFormat,
        timeout: Duration,
        secret: Option<String>,
        headers: std::collections::BTreeMap<String, String>,
        configured: Option<reqwest::Client>,
    ) -> Result<Self> {
        if format == WebhookFormat::Feishu && !cfg!(feature = "notify-webhook") {
            return Err(CoreError::Alert("Feishu requires notify-webhook".into()));
        }
        let client = configured
            .map_or_else(
                || {
                    reqwest::Client::builder()
                        .timeout(timeout)
                        // 禁用重定向 (评审 P2):reqwest 默认跟随 10 跳，301/303 会把告警
                        // POST 降级为 GET 发往新目标 —— 告警可能"成功"投到错误端点。
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                },
                Ok,
            )
            .map_err(|e| crate::error::CoreError::Alert(format!("http client build: {e}")))?;
        // F37:自定义头构造期一次性转换（notify 热路径零校验开销）。产品路径
        // 的非法头已被 config.validate 拒绝，这里只兜底库直构：非法名（非
        // RFC 7230 token）/非法值（含 CR/LF 等控制字节）WARN 丢弃 —— WARN
        // 只带头名，头值可能是敏感 token，永不落日志（F29 密钥纪律同口径）。
        let headers = headers
            .iter()
            .filter_map(|(name, value)| {
                match (
                    reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                    reqwest::header::HeaderValue::from_str(value),
                ) {
                    (Ok(n), Ok(v)) => Some((n, v)),
                    _ => {
                        tracing::warn!(header = %name, "webhook custom header invalid; dropped");
                        None
                    }
                }
            })
            .collect();
        let notifier = Self {
            url,
            format,
            timeout,
            client,
            secret,
            headers,
        };
        #[cfg(not(feature = "notify-webhook"))]
        if notifier.secret.is_some() {
            // 库调用方直构面 (runtime 产品路径在 notify-webhook 关闭时根本不会
            // 走到这里，该 WARN 只提示库形态下的组合错配);读取本字段同时避免
            // feature 关闭组合下的 dead_code 警告。
            tracing::warn!(
                "webhook secret configured but notify-webhook feature disabled; requests sent unsigned"
            );
        }
        Ok(notifier)
    }

    fn render(&self, event: &AlertEvent) -> serde_json::Value {
        match self.format {
            WebhookFormat::Slack => serde_json::json!({
                "text": format!(
                    "[{:?}] {:?}/{:?}: {} (x{})",
                    event.severity, event.target, event.check, event.reason, event.occurrences
                )
            }),
            WebhookFormat::Json => serde_json::to_value(event)
                .unwrap_or_else(|_| serde_json::json!({"error": "serialize"})),
            WebhookFormat::Feishu => {
                let title = match event.category {
                    Category::Alert if event.check == RECOVER_CHECK => "自动恢复停止",
                    Category::Alert => "服务告警",
                    Category::Escalate => "告警升级",
                    Category::Resolve => "服务恢复",
                    Category::Flap => "告警抖动",
                };
                let severity = match event.severity {
                    Severity::Warning => "警告",
                    Severity::Critical => "严重",
                };
                let mut message = format!(
                    "【service-watch】{title}\n事件时间：{}\n目标：{}\n检查：{}\n级别：{severity}\n详情：{}\n累计次数：{}\n事件编号：{}",
                    feishu_event_time(event.last_seen),
                    event.target,
                    event.check,
                    event.reason,
                    event.occurrences,
                    event.incident
                );
                if let Some(observed) = &event.observed {
                    use std::fmt::Write as _;
                    let _ = write!(message, "\n观测值：{observed}");
                }
                serde_json::json!({ "msg_type": "text", "content": { "text": message } })
            }
        }
    }
}

#[async_trait]
impl crate::alert::Notifier for WebhookNotifier {
    async fn notify(&self, event: &AlertEvent) -> Result<()> {
        let body = self.render(event);
        #[cfg(feature = "notify-webhook")]
        let body = if self.format == WebhookFormat::Feishu
            && let Some(secret) = &self.secret
        {
            let timestamp = u64::try_from(jiff::Timestamp::now().as_second())
                .map_err(|_| CoreError::Alert("Feishu timestamp before Unix epoch".into()))?
                .to_string();
            let mut body = body;
            body["sign"] = feishu_signature(&timestamp, secret).into();
            body["timestamp"] = timestamp.into();
            body
        } else {
            body
        };
        // JSON 和 Slack 的签名覆盖实际发送的字节。
        let body_bytes = serde_json::to_vec(&body)?;
        let mut request = self
            .client
            .post(self.url.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(self.timeout);
        // F37:自定义头全部叠加（在签名头之外；同名冲突时 reqwest 侧 append，
        // 两类头共存 —— 签名头总是附加，不因同名自定义头而丢弃；保留头警示见
        // 模块 doc）。头值只进请求头，不进任何 tracing 字段。
        for (name, value) in &self.headers {
            request = request.header(name.clone(), value.clone());
        }
        // 签名值与密钥都只进请求头，不进任何 tracing 字段;签名随 notify-webhook
        // feature 门控，关闭组合下本段整体不参与编译 (request 无需 mut)。
        #[cfg(feature = "notify-webhook")]
        let request = if self.format != WebhookFormat::Feishu
            && let Some((name, value)) =
                super::signature::signature_header(self.secret.as_deref(), &body_bytes)
        {
            request.header(name, value)
        } else {
            request
        };
        // 请求失败时 reqwest 的错误默认含 URL，其中飞书的 hook 路径即凭据。
        let mut resp = request
            .body(body_bytes)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(CoreError::Alert(format!("webhook status {status}")));
        }
        if self.format == WebhookFormat::Feishu {
            let mut response_body = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(reqwest::Error::without_url)? {
                if chunk.len() > MAX_FEISHU_RESPONSE_BYTES - response_body.len() {
                    return Err(CoreError::Alert("Feishu webhook response too large".into()));
                }
                response_body.extend_from_slice(&chunk);
            }
            let FeishuResponse { code } = serde_json::from_slice(&response_body)?;
            if code != 0 {
                return Err(CoreError::Alert(format!("Feishu webhook code {code}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::alert::{Category, Severity};
    use std::time::SystemTime;

    fn sample() -> AlertEvent {
        AlertEvent {
            incident: 42,
            category: Category::Alert,
            severity: Severity::Critical,
            target: "web-1".into(),
            check: "api".into(),
            reason: "connection refused".into(),
            observed: None,
            first_seen: SystemTime::UNIX_EPOCH,
            last_seen: SystemTime::UNIX_EPOCH,
            occurrences: 3,
        }
    }

    fn notifier(format: WebhookFormat) -> WebhookNotifier {
        WebhookNotifier::new(
            url::Url::parse("http://127.0.0.1:1/hook").unwrap(),
            format,
            Duration::from_millis(200),
            None,
            std::collections::BTreeMap::new(),
        )
        .unwrap()
    }

    // ---- F37:自定义投递头（构造期转换 / 非法项丢弃；线上叠加语义由
    // tests/alert_routing.rs 的双 stub 集成测试覆盖）----

    /// 合法头保留并按 HeaderName 小写归一；非法名（非 token）/非法值（CR/LF）
    /// 构造期 WARN 丢弃，不 panic、不误伤其余头。空值是合法 HTTP 头值
    /// (HeaderValue::from_str("") = Ok) —— notifier 兜底只拦 HTTP 非法项，
    /// 「值不得为空」是 config 层的注入面策略 (产品配置到不了这里)。
    #[test]
    fn custom_headers_collected_and_invalid_dropped() {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("X-Auth-Token".to_string(), "route-secret".to_string());
        headers.insert("Bad Header".to_string(), "v".to_string());
        headers.insert("X-Inj".to_string(), "line1\r\nline2".to_string());
        headers.insert("X-Empty".to_string(), String::new());
        let n = WebhookNotifier::new(
            url::Url::parse("http://127.0.0.1:1/hook").unwrap(),
            WebhookFormat::Json,
            Duration::from_millis(200),
            None,
            headers,
        )
        .unwrap();
        let kept: Vec<&str> = n.headers.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            kept,
            vec!["x-auth-token", "x-empty"],
            "非法名/值丢弃;合法 token 头保留 (HeaderName 小写归一，含合法空值)"
        );
        assert_eq!(
            n.headers[0].1,
            reqwest::header::HeaderValue::from_static("route-secret")
        );
    }

    /// Slack 格式:{"text": 一行摘要},含 target/check/reason/occurrences。
    #[test]
    fn slack_payload_is_text_object() {
        let body = notifier(WebhookFormat::Slack).render(&sample());
        assert_eq!(
            body["text"].as_str().unwrap(),
            "[Critical] \"web-1\"/\"api\": connection refused (x3)"
        );
    }

    /// JSON 格式:AlertEvent 原样序列化 (字段完整)。
    #[test]
    fn json_payload_is_full_event() {
        let body = notifier(WebhookFormat::Json).render(&sample());
        assert_eq!(body["incident"].as_u64(), Some(42));
        assert_eq!(body["category"].as_str(), Some("alert"));
        assert_eq!(body["severity"].as_str(), Some("critical"));
        assert_eq!(body["occurrences"].as_u64(), Some(3));
        assert_eq!(body["reason"].as_str(), Some("connection refused"));
    }

    #[cfg(feature = "notify-webhook")]
    #[test]
    fn feishu_displays_event_time_across_midnight_without_signing() {
        let n = notifier(WebhookFormat::Feishu);
        for category in [
            Category::Alert,
            Category::Escalate,
            Category::Resolve,
            Category::Flap,
        ] {
            let event = AlertEvent {
                category,
                last_seen: SystemTime::UNIX_EPOCH + Duration::from_secs(16 * 3600 + 62),
                ..sample()
            };
            let body = n.render(&event);
            assert!(
                body["content"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("事件时间：1970-01-02 00:01:02 (UTC+08:00)")
            );
            assert!(body.get("timestamp").is_none());
        }
    }

    #[cfg(feature = "notify-webhook")]
    #[test]
    fn feishu_signature_matches_known_vector() {
        assert_eq!(
            feishu_signature("1599360473", "feishu-test"),
            "AQTVX8Pc3jjU1euSJY/X+HMkJqCdWBWWLF55Zc26Nzo="
        );
    }

    #[cfg(feature = "notify-webhook")]
    #[tokio::test]
    async fn feishu_posts_signed_text_and_requires_business_success() {
        use axum::{Json, Router, extract::Path, http::HeaderMap, routing::post};
        use serde_json::{Value, json};

        let app = Router::new().route(
            "/{outcome}",
            post(|Path(outcome): Path<String>, headers: HeaderMap, Json(body): Json<Value>| async move {
                assert!(headers.get("X-Service-Watch-Signature").is_none());
                assert_eq!(body["msg_type"], "text");
                let text = body["content"]["text"].as_str().unwrap();
                assert!(text.contains("服务恢复"));
                assert!(text.contains("事件时间：1970-01-01 08:00:00 (UTC+08:00)"));
                assert!(text.contains("web-1"));
                let timestamp = body["timestamp"].as_str().unwrap();
                let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs();
                assert!(now.abs_diff(timestamp.parse().unwrap()) < 60);
                assert_eq!(body["sign"], feishu_signature(timestamp, "feishu-test"));
                Json(match outcome.as_str() {
                    "accept" => json!({"code": 0, "msg": "success"}),
                    "reject" => json!({"code": 19021, "msg": "sign match fail"}),
                    "oversized" => json!({"code": 0, "padding": "x".repeat(MAX_FEISHU_RESPONSE_BYTES)}),
                    _ => json!({}),
                })
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let event = AlertEvent {
            category: Category::Resolve,
            ..sample()
        };
        for outcome in ["accept", "reject", "missing-code", "oversized"] {
            let notifier = WebhookNotifier::new(
                format!("http://{addr}/{outcome}").parse().unwrap(),
                WebhookFormat::Feishu,
                Duration::from_secs(2),
                Some("feishu-test".into()),
                Default::default(),
            )
            .unwrap();
            use crate::alert::Notifier as _;
            let result = notifier.notify(&event).await;
            match outcome {
                "accept" => result.unwrap(),
                "reject" => assert!(result.unwrap_err().to_string().contains("19021")),
                "oversized" => assert!(result.unwrap_err().to_string().contains("too large")),
                _ => assert!(result.is_err()),
            }
        }
    }

    // ---- F29:HMAC-SHA256 签名:实现与 RFC 4231 向量测试均在 super::signature
    // (F34 下沉);端到端签名投递由 tests/alert_routing.rs 集成锁定 ----
}
