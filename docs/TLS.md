# TLS 与 mTLS 部署指南

[文档中心](README.md) · [本机证书与双端实验](TLS-LAB.md) · [生产迁移与换证](TLS-ROLLOUT.md) · [接口速查](API.md)

适用于支持原生 Fleet TLS 的构建。原有 HTTP 配置可继续使用。私有证书、环境变量和访问令牌由部署环境提供，示例中的路径需要替换。建议先在一个只读测试节点上验证，再开启管理动作。

## 1. 选择认证方式

| 场景 | 监听端 | 调用端 |
| --- | --- | --- |
| 本机 HTTP | 不设置 TLS 字段 | HTTP 地址，不配置证书 |
| 使用系统信任库的 HTTPS | `tls_cert` 与 `tls_key` | HTTPS 地址，使用系统信任库 |
| 私有 CA 签发的 HTTPS | 同上 | 指定 `ca_cert` 或 CLI 的 `--ca-cert` |
| 强制 mTLS | 另配 `client_ca_cert` | 同时提供 `client_cert` 和 `client_key`。服务端证书仍需受信 |

- 监听端的 `tls_cert` 是服务端 PEM 证书链，叶证书排在第一位。`client_ca_cert` 存放受信的客户端签发 CA。两者用途不同。CA 签名私钥不应部署到运行节点。
- 客户端显式配置 `ca_cert` 时仅信任该 PEM 文件中的受信根。证书 SAN 要与 URL 的主机名或 IP 匹配。使用回环 IP 访问时需匹配对应 IP。
- 使用单独的 PEM 私钥文件，支持未加密的 PKCS#8、PKCS#1 和 SEC1。只授予相应服务账户读取权限。示例不包含真实凭据。显式客户端 TLS 配置要求 HTTPS，禁用自动重定向和系统代理，不从其他目标继承证书。
- TLS 握手先于 HTTP。启用 mTLS 后，健康检查、页面、静态资源和 API 都需要受信客户端证书。控制令牌、Fleet 用户角色、分组权限和心跳签名仍分别校验。浏览器访问前须在本机安装受信根并配置客户端身份。
- 同一监听端口只提供一种协议。错误的证书、缺少路径或无法匹配的密钥会中止配置加载，不会切换到明文。

## 2. Agent 与命令行

```toml
[agent]
data_dir = "./data"

[control]
enabled = true
listen = "127.0.0.1:9170"
token = "replace-with-agent-token"
tls_cert = "/etc/sw/agent-chain.pem"
tls_key = "/etc/sw/agent.key"
client_ca_cert = "/etc/sw/operator-ca.pem"
```

只启用单向 TLS 时删掉 `client_ca_cert`。以下示例通过 `SERVICE_WATCH_TOKEN` 提供 Agent 令牌。客户端证书和私钥成对使用。不能把私有 CA 或客户端证书选项与 `--insecure` 一起使用。

```sh
monitor-agent --check-config agent.toml
monitor-agent --config agent.toml
# 在另一个终端执行
monitorctl --url https://127.0.0.1:9170 --ca-cert /etc/sw/agent-ca.pem \
  --client-cert /etc/sw/operator.pem --client-key /etc/sw/operator.key status
```

`--check-config` 会读取已启用的 TLS 文件，检查格式与配对，显示检查项的恢复绑定。它不会执行网络探测，主机名、证书有效期和对端的客户端认证策略需通过真实连接核对。

## 3. Fleet 拉取、操作与桌面连接

Server 监听证书写在顶层。每个节点的 `tls` 只用于该 Agent 的概览、操作、回执和升级前后检查。升级器使用单独的 URL、令牌与身份。以下配置假定所有程序在同机，且三个令牌环境变量已分别设置。

```toml
listen = "127.0.0.1:9180"
tls_cert = "/etc/sw/fleet-chain.pem"
tls_key = "/etc/sw/fleet.key"
client_ca_cert = "/etc/sw/fleet-clients.pem"
audit_path = "./operations.jsonl"

[[users]]
name = "ops"
role = "admin"
groups = ["east"]
token_env = "SW_OPERATOR"

[[nodes]]
name = "api-01"
group = "east"
url = "https://127.0.0.1:9170"
managed = true
token_env = "SW_AGENT_TOKEN"
tls = { ca_cert = "/etc/sw/agent-ca.pem", client_cert = "/etc/sw/poller.pem", client_key = "/etc/sw/poller.key" }

[nodes.updater]
url = "https://127.0.0.1:9190"
token_env = "SW_UPDATER_TOKEN"
tls = { ca_cert = "/etc/sw/updater-ca.pem", client_cert = "/etc/sw/rollout.pem", client_key = "/etc/sw/rollout.key" }
```

将前两节组合使用时，核对以下对应关系。TOML 的 `token` 和 `secret` 是直接值，`token_env` 和 `push_secret_env` 填环境变量名。示例中的占位字符串必须替换，不要把真实凭据写进仓库。

| 配置 | 必须对应 |
| --- | --- |
| Agent 的 `control.token` | Fleet 进程读取的 `SW_AGENT_TOKEN` 和 CLI 进程读取的 `SERVICE_WATCH_TOKEN` 的值 |
| Agent 的 `client_ca_cert` | 能验证轮询器、操作员和 Updater 就绪探测证书的 CA 包 |
| Fleet 的 `client_ca_cert` | 能验证浏览器、桌面查看器和签名推送客户端证书的 CA 包 |
| Fleet 用户的 `SW_OPERATOR` | 使用该账号的桌面端 `SERVICE_WATCH_SERVER_TOKEN` 或浏览器登录令牌 |
| Updater 的 `updater_token_env` | Fleet 对应节点 `nodes.updater.token_env` 引用的同一令牌值，必须与 Agent 控制令牌区分 |

如只读接入，可删除 `managed` 和整个 `[nodes.updater]`，将角色改为 viewer。非回环节点仍要求 HTTPS 和令牌。Server 监听非回环地址仍需显式配置 `allow_non_loopback = true` 和用户。

```sh
monitor-server --config server.toml --check-config
monitor-server --config server.toml
# 查看器使用 SERVICE_WATCH_SERVER_TOKEN 或界面登录
monitor-desktop --connect 127.0.0.1:9180 --ca-cert /etc/sw/fleet-ca.pem \
  --client-cert /etc/sw/viewer.pem --client-key /etc/sw/viewer.key
```

桌面端只连接回环 IP。仅用系统根时加 `--tls`，提供任一证书选项会自动使用 HTTPS。启用 desktop 功能的 `monitor-server --desktop` 自动沿用监听协议，接受相同的 CA、客户端证书和私钥参数。浏览器入口为 `https://127.0.0.1:9180/` 与 `https://127.0.0.1:9170/ui`。

## 4. 签名上报、健康探测与告警

推送与拉取使用不同的节点条目。推送节点只配置 `name`、`group`、`push_secret_env`，不能同时配置拉取地址、调用证书或管理权限。Agent 的签名密钥应与该节点上报密钥一致。

```toml
[metrics]
enabled = true
interval = "10s"
timeout = "3s"
url = "https://fleet.example.org/v1/heartbeat/edge-02"
secret = "replace-with-heartbeat-secret"
tls = { ca_cert = "/etc/sw/fleet-ca.pem", client_cert = "/etc/sw/push.pem", client_key = "/etc/sw/push.key" }

[[check]]
name = "business-health"
kind = "http"
url = "https://api.example.org/health"
tls = { ca_cert = "/etc/sw/app-ca.pem", client_cert = "/etc/sw/probe.pem", client_key = "/etc/sw/probe.key" }
```

下列位置也接受同样的客户端证书表。

| 位置 | 作用 |
| --- | --- |
| `[service.activate]` 内的 `tls` | HTTPS 激活钩子，不能用于命令钩子 |
| `[alert]` 内的 `tls` | 默认 Webhook |
| `[[alert.routes]]` 内的 `tls` | 这一条路由的 Webhook，需单独声明 |
| `[alert]` 内的 `deadman_tls` | 存活心跳 |
| Server 顶层 `offline_webhook_tls` | 与 `offline_webhook_env` 配合的离线与恢复通知 |

HTTP 探测中可识别的 TLS 握手失败视为无法取得可信观测，不推进连续失败和恢复计数。连接超时、业务状态码等仍沿用探测策略。明确设置 TLS 后不跟随跳转，探测 URL 应直接指向最终端点。

## 5. 升级器

保留原有 Agent 路径、配置路径和制品来源设置。以下字段放在 `[source]` 之前。升级器仍只监听回环地址，启动和恢复后通过本机回环 IP 检查 Agent。

```toml
listen = "127.0.0.1:9190"
updater_token_env = "SW_UPDATER_TOKEN"
tls_cert = "/etc/sw/updater-chain.pem"
tls_key = "/etc/sw/updater.key"
client_ca_cert = "/etc/sw/rollout-ca.pem"
control = "https://127.0.0.1:9170"
token_env = "SW_AGENT_TOKEN"
control_tls = { ca_cert = "/etc/sw/agent-ca.pem", client_cert = "/etc/sw/readiness.pem", client_key = "/etc/sw/readiness.key" }
```

私有 direct 或 manifest 源可另外设置顶层 `download_tls`。启用后禁止下载重定向，清单和包须同协议、主机与端口。GitHub 来源不支持指定私有下载身份。升级器不会把 Agent 的探测凭据转发给镜像。

## 6. PostgreSQL

明文模式仅支持单个回环 IP。要连接远端服务器或使用数据库双向认证，在 Server 顶层添加以下字段。数据库连接字符串由环境变量提供，使用单个 TCP 主机，禁止 `hostaddr` 覆盖。

```toml
postgres_env = "SW_DATABASE"
postgres_tls = { ca_cert = "/etc/sw/db-ca.pem", client_cert = "/etc/sw/archive.pem", client_key = "/etc/sw/archive.key" }
```

数据库 TLS 必须提供 `ca_cert`。仅做服务端认证时省略客户端密钥对。程序强制要求 TLS，拒绝 `sslmode=disable`。写入、重连、历史读取、用量统计、备份、还原和清理使用相同的连接规则。还原时使用目标数据库环境变量，证书文件由部署方在相应路径准备，私钥不随备份复制。

## 7. 证书轮换与排查

1. 先更新受信 CA 包并验证新旧证书，再替换各自的叶证书与私钥。需要过渡时在同一个 PEM 包中放入多个受信 CA。
2. Agent 检查项和激活钩子的出站证书可随拓扑重载重新读取。新文件无效时拒绝重载并保留原配置。监听证书、推送、告警、Server 与升级器需重启相应进程。重启前备份配置、两代恢复日志和重投队列。
3. 遇到 `tls_error` 先核对可信根、SAN、有效期、用途和证书链。HTTP 401/403 应核查令牌与分组。握手成功不能代替这些检查。
4. Docker 双端 mTLS 的文件布局和健康检查见 [Docker 指南](DOCKER.md)。不要把 CA 签名私钥放入挂载目录、镜像或代码仓库。
