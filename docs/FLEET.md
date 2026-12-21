# 多节点监控部署

## 部署方式

| 场景 | 运行程序 | 依赖 |
| --- | --- | --- |
| 单机监控 | `monitor-agent` | 本地配置及可写数据目录 |
| 集中看板 | `monitor-server` | 可选节点清单，允许空清单 |
| 集中监控 | 管理机运行 Server，各业务机运行 Agent | 管理机能访问各 Agent 的控制面 |

两个程序沿用现有工作区和包版本，各自构建、复制和启动。无需共享文件、数据库或消息队列。Server 只读，不负责启动、停止、修改或重启业务进程。Agent 的检查、告警和恢复始终在本机执行。

### 仅部署 Agent

```bash
cargo build --release -p monitor-agent --bin monitor-agent
./target/release/monitor-agent --config service-watch.toml
```

按 [示例](../config/config.example.toml) 修改业务程序路径和检查项。仅验证联通时可使用下面的最小配置，无需托管任何业务进程。

```toml
[agent]
data_dir = "./data"

[control]
enabled = true
listen = "127.0.0.1:9170"
```

### 仅部署 Server

```bash
cargo build --release -p monitor-agent --bin monitor-server --no-default-features --features server
./target/release/monitor-server
```

打开 [本机看板](http://127.0.0.1:9180/)。首次启动默认清单为空。停止该进程，按 [节点示例](../config/server.example.toml) 准备配置后再启动。

```bash
./target/release/monitor-server --config config/server.example.toml --check-config
./target/release/monitor-server --config config/server.example.toml
```

配置检查只验证结构、地址和环境变量，不探测节点。配置变化后重启 Server。Linux 可单独使用 [systemd unit](deploy/systemd/monitor-server.service)，将二进制放到 /usr/local/bin，配置放到 /etc/service-watch/server.toml 并允许动态服务用户读取。令牌环境变量可放在仅 root 可读的 /etc/service-watch/server.env 中。无需安装 Agent unit。

## 跨主机接入

1. Agent 需要包含默认的 `control-http` 功能及新增的 `GET /v1/overview`。在 Agent 的 `[control]` 配置内网监听地址、`tls_cert`、`tls_key` 和独立的 `token`。只允许管理机访问该端口。
2. 在管理机配置同一令牌对应的环境变量。现有 Agent 的控制令牌也能执行管理操作，应按管理凭据保护。Server 仅发送 GET，不记录令牌，也不通过 API 返回节点地址或请求头。
3. 在 Server 配置中为每台 Agent 增加一个节点。名称唯一，限 1 到 64 个 ASCII 字母、数字、点、连字符或下划线，不能单独使用 `.` 或 `..`。

```toml
listen = "127.0.0.1:9180"
interval_secs = 10

[[nodes]]
name = "orders-01"
url = "https://orders-01.example.org:9170"
token_env = "ORDERS_01_AGENT_TOKEN"
```

非回环节点要求 HTTPS 和 token_env，证书须由管理机信任且匹配主机名。仅回环 IP 允许 HTTP。URL 只填源地址，不接受路径前缀、查询参数或内嵌凭据。连接不跟随重定向，不使用系统代理。暂不支持配置客户端证书，强制 mTLS 的节点无法直接接入。

看板只允许回环监听，本地用户无需登录即可读取所有节点数据。跨机访问可用 SSH 端口转发，或由带身份认证的反向代理提供 HTTPS。不要直接公开看板。

## 接口和故障处理

| Server 路径 | 含义 |
| --- | --- |
| GET /health | Server 本身存活，空清单或节点离线仍返回 200 |
| GET /v1/nodes | 节点摘要、最近成功时间、连接状态及错误类别 |
| GET /v1/nodes/{name} | 最近一次成功的 overview、最近成功时间及当前错误。未知节点返回 404 |

每个节点首次立即拉取，此后每 2 至 3600 秒拉取一次，默认 10 秒。最多 256 个节点，每节点最多一个在途请求。请求超时取 5 秒和轮询间隔减 1 秒的较小值。每份响应上限 1 MiB。

- `pending` 表示首次请求尚未完成。成功时为 `online`，业务健康还要看 ready、检查和恢复状态。
- 拉取失败立即标记为 `offline`。这只代表本轮采集失败。查看 error 区分网络或 TLS 异常、鉴权失败、旧 Agent 不支持接口、响应过大或格式异常。
- 失败时保留上次成功值，必须结合状态及 last_success 使用。恢复后自动覆盖。Server 重启清空缓存，不保存历史。看板每 5 秒读取缓存，不会额外轮询 Agent。
- Agent 的 overview 组合最近一次状态、运行指标、硬件和进程采样。不同来源的更新时间可能不同，sampled_at 是硬件采集时间。时间字段沿用 SystemTime 的 secs_since_epoch 和 nanos_since_epoch。

## Prometheus

直接抓取 Agent 的 `/metrics?format=prometheus`。新增的 `service_watch_` 指标覆盖主机 CPU 和内存、磁盘容量及可用空间、网卡收发字节、温度、风扇、电压和已监控进程的 CPU 与内存。缺失值不输出。网卡 interval_bytes 是两轮采集之间的增量，不是累计计数器。设备标签包含采集序号和名称，排序变化会改变序号。进程标签为 PID，重启或复用时可能变化。原 JSON /metrics 及推送协议保持不变。
