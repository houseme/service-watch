# HTTP 接口与权限速查

[文档中心](README.md) · [证书配置](TLS.md) · [运行实验](TLS-LAB.md) · [操作核对](OPERATIONS.md)

先确定请求发往哪个进程。以下端口均为本机示例，实际地址以配置为准。启用 mTLS 后所有路径先做证书认证，包括健康检查和登录页面。下文的公开路径仅表示无需 HTTP Bearer 令牌。

| 进程 | 常用端口 | 调用方凭据 |
| --- | --- | --- |
| Agent | 9170 | 配置了 control.token 时提供对应 Bearer 令牌 |
| Fleet Server | 9180 | 使用 Server 用户令牌，按角色和 groups 过滤。上报路径单独验签 |
| Updater | 9190 | serve 模式需要专用令牌，只监听回环地址 |

## Agent

| 方法与路径 | 返回值或副作用 |
| --- | --- |
| GET /health、GET /ui | 浅存活与静态登录页，公开 |
| GET /、GET /ready | 受保护的状态页和就绪状态。就绪不能证明所有业务目标正常 |
| GET /status、GET /v1/overview | 目标与恢复状态，或含资源、进程和指标的完整概览 |
| GET /metrics | 默认 JSON，使用 `?format=prometheus` 获取文本 |
| GET /metrics/history | `?range=300&view=charts` 返回图表数据。省略 view 获取完整报告。最多 600 点 |
| GET /v1/journal | `?target=api&type=process_exit&tail=20`。检查 truncated，必要时读取原始日志副本 |
| GET /v1/config | 生效配置的脱敏视图。不要将响应直接写回配置文件 |
| POST /v1/check/{target} | 请求下一轮探测。完成后还要核对 checks_ok |
| POST /v1/restart/{target} | 仅限可管理的服务。检查旧实例退出证据、新身份或 SCM 状态 |
| POST /v1/reset/{target} | 可能解除锁定、清空预算并安排启动。先核对故障原因与遗留实例 |
| POST /v1/reload | 空请求重读启动配置。可用 JSON 指定 Agent 本机路径。仅热应用目标拓扑 |
| POST、DELETE /v1/silence/{target} | POST 使用 `{"duration":600,"reason":"maintenance"}`，单位秒。DELETE 提前解除。静默不暂停恢复 |
| GET /v1/operations/{id} | 查询已有回执，不执行原命令 |

### 有执行证据的请求

对 check、restart、reset、reload 可加 `X-Track-Operation: true`，或用 `Idempotency-Key` 预先指定唯一编号。接受后从响应头 `X-Operation-Id` 获取实际编号。以下 Bash 示例仅触发一次检查。它要求已有名为 api 的目标、已配置的环境变量和已授权的证书。

```bash
base=https://127.0.0.1:9170
id=$(openssl rand -hex 16)
printf '本次编号 %s\n' "$id"
agent_request() {
  printf 'Authorization: Bearer %s\n' "$SERVICE_WATCH_TOKEN" |
    curl --noproxy '*' --max-time 10 --cacert "$CA_FILE" \
      --cert "$CLIENT_CERT" --key "$CLIENT_KEY" -sS -H @- "$@"
}
agent_request -i -X POST -H "Idempotency-Key: $id" "$base/v1/check/api"
agent_request -i "$base/v1/operations/$id"
```

收到 202 只表示已入队。记录响应中的实际 ID，再按原 ID 查询。若第一次仍为 queued 或 running，可稍后重复 GET。completed 表示操作已完成，检查可能同时返回 `checks_ok=false`。rejected、failed 和 unknown 的处置见[操作手册](OPERATIONS.md)。不要对有副作用的请求配置无条件重试。旧 Agent 可能忽略跟踪头。

## Fleet Server

| 方法与路径 | 使用范围 |
| --- | --- |
| GET /health、GET /、GET /nodes/{name} | 公开的存活接口、看板和详情页框架。能打开页面不代表可读取节点 |
| GET /v1/session | 当前用户、角色与授权组 |
| GET /v1/nodes、GET /v1/nodes/{name} | 清单与详情。清单支持 `?ip=192.0.2.10` 精确匹配 |
| GET /v1/nodes/{name}/history | limit 为 1–720。数据库模式可用最早记录的 archive_id 作为 before_id 查询更早页 |
| GET /v1/events、GET /v1/report | 近期变化和运行期报告。报告可用 `?group=east` 限定组 |
| GET /v1/diagnostics | 仅限无分组限制的 admin。含归档及连接通知状态 |
| GET /v1/versions | 可见版本目录。受限的非管理员看不到版本列表 |
| POST /v1/actions | 提交整批。operator 可 check、restart，admin 另可 reset、deploy、upgrade。viewer 不可执行 |
| GET /v1/actions/recent | 查看最近有权核对的批次。普通操作员只看自己发起的批次 |
| POST /v1/actions/{id}/review | 核对回执并写审计，不重发已有动作 |
| POST /v1/heartbeat/{name} | 预登记的推送节点，使用独立签名密钥 |

### 批量请求与复核

```json
{"nodes":["api-01","api-02"],"action":"check","target":"business-health"}
```

使用 Server 用户令牌和 `Content-Type: application/json`。每批 1–32 个不同节点，全部需允许管理并处于调用者权限范围内。check、restart、reset 传 target，deploy 和 upgrade 传 version。deploy 选择 Agent 本地已有配置，不能上传配置内容。升级还要核对目标版本和就绪状态。

保存响应头 `X-Batch-Id` 及每个节点的结果。HTTP 成功仍可能有 queued、unknown 或 not_attempted。若结果行缺失，在 recent 中按批次 ID 查找，再调用 review。查询最多覆盖审计文件尾部 4 MiB 和 64 个批次，遇到截断或历史归属已变化时需要离线核对。不可将多节点操作视为可自动回滚的整体事务。

### 签名上报

发送 MetricsReport JSON，按实际请求体字节计算 HMAC-SHA256，以 `X-Service-Watch-Signature: sha256=<小写十六进制>` 传递。签名后不得重排 JSON。请求体上限 16 KiB。采样时间 last_collect_at 必须存在，不能早于接收时间三个轮询周期以上，也不能超前 30 秒以上。同一运行期内必须比上次接受的时间更新。成功返回 204。mTLS 不替代签名。

## Updater

GET /v1/release 返回该节点可用的正式版本。POST /v1/upgrade 只接受指定版本的请求体，安装来源由节点配置确定。升级失败或断连先检查本机事务与实际版本，避免重复发起。具体部署与回退见[升级指南](UPDATER.md)。

## 故障判断

| 现象 | 优先检查 |
| --- | --- |
| 没有 HTTP 状态码 | 端口、协议、握手、证书、超时。先用同一身份访问健康接口 |
| 400、413、422 | 请求字段、类型、大小，心跳是否带采样时间 |
| 401、403 | 令牌、操作角色、组、节点管理开关，或心跳签名 |
| 404 | 路由、授权范围、首次心跳、回执保留期 |
| 409 | 根据端点区分 Fatal、重复 ID、批次占用、升级冲突或心跳时间冲突 |
| 503 | 队列、持久化、审计路径或数据库状态。先核查是否已产生副作用 |

实现入口见 [Agent 路由](../crates/monitor-core/src/control/mod.rs)、[Fleet 接入](../crates/monitor-core/src/server.rs)、[批量操作](../crates/monitor-core/src/server/operations.rs)和 [Updater](../crates/monitor-core/src/updater/mod.rs)。
