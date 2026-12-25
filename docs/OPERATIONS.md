# 恢复、操作核对与数据交接

适用于包含 F40–F50 的构建。上线前先执行 `monitor-agent --state-format` 和 `monitor-agent --check-config FILE`，核对二进制、恢复格式与逐检查的绑定预览。两条命令均不启动业务服务。

私有 CA、客户端证书和双向认证的部署步骤见 [TLS 与 mTLS](TLS.md)。配置备份包含路径，证书和密钥需另行部署。受保护的数据库还原会使用备份配置中的 `postgres_tls`，请事先核对目标数据库的信任链和授权。

## 选择恢复对象

先用独立检查观测一段时间。只有当探测端点确实能代表本机目标、重启能改善故障、依赖和维护窗口允许时，才配置 `recover_service`。远程数据库或公共网关超时通常不宜直接触发本地应用重启。

```toml
[[service]]
name = "api"
command = "/opt/example/api"

[[check]]
name = "api-health"
kind = "http"
url = "http://127.0.0.1:8080/health"
recover_service = "api"
interval = "10s"
timeout = "3s"

[[check]]
name = "api-rss"
kind = "process"
process = "service:api"
mem_threshold_mb = 2048
```

- HTTP 和 TCP 同名不会自动绑定。只需要告警时省略 `recover_service`。启用前确认服务允许重启，阈值、启动宽限、连续确认次数和预算适合该服务。
- 普通进程检查用 `service:api` 精确选择监管服务，`watch:api` 选择只读目标。`pid:1234` 只观察。旧写法只接受唯一命中，包括后缀。多个候选时按报错改成带类型的完整名称。热重载不能把同一个旧后缀悄悄指向另一服务。
- Windows Private Bytes 继续使用原始精确服务名和 image。它只告警。RSS 高位取证只写日志。计划回收由独立的 Windows 任务控制。
- Agent 重启后按本地 journal 核对身份。检查点、上一代和本代需一起保留。旧格式已经淘汰的状态无法推断。出现代际缺口提示或检查点校验失败时，先停止自动接管，核实已有进程、Fatal、未决启动和预算，保留原始文件再从同一时间点的备份恢复。不要删除 journal 来解除锁定。

## 从命令入队到执行证据

```sh
monitorctl check api --wait 30
monitorctl restart api --wait 90
monitorctl reload --wait 15
monitorctl operation OPERATION_ID
```

设置 `SERVICE_WATCH_TOKEN` 后运行 CLI。上面的重启和重载会改变服务状态，仅对确认可操作的目标执行。复位只在排除故障、确认不存在未接管实例后执行。省略 `--wait` 时打印入队结果和可用的操作编号。

HTTP 客户端可对 check、restart、reset、reload 的 POST 请求加 `X-Track-Operation: true`。接受后返回 HTTP 202 和 `X-Operation-Id`。通过带相同鉴权的 `GET /v1/operations/{id}` 读取回执。队列或回执表满时返回 503，已知 Fatal 的重启请求返回 409。客户端等待范围为 1–300 秒，超时不会取消已入队的命令。

| 回执 | 如何处理 |
| --- | --- |
| queued / running | 仅提交或等待执行证据。用原 ID 查询 |
| completed | check 已获得新的探测结果，reset 已确认记录，reload 已应用拓扑，restart 已确认新实例运行或 SCM 运行状态。检查 `before`、`after` 及 `checks_ok`，后者为空代表尚无完整业务证据 |
| rejected / failed | 读取 detail 并处理目标、依赖、启动或配置问题 |
| unknown / 404 / 旧版无编号 | 对照状态、实例及 journal 人工核实。禁止自动重发有副作用的命令 |

Agent 在执行跟踪命令前同步记录意图，结果确认后再发布终态，最多保留 256 条回执。重启后可继续查询，只有意图的记录标记为 `unknown / agent_restarted`。重放不会执行命令。入队后、写入意图前若 Agent 退出，编号可能查不到，仍需对照审计和实例状态核实。

需要在请求断开后核对操作时，为每次操作生成唯一编号，通过 `monitorctl --operation-id ID` 或 HTTP `Idempotency-Key` 预先指定。编号只能包含 16–64 个十六进制字符或连字符，不能使用凭据。使用该请求头自动启用跟踪。编号仍在表中时重复提交返回 409，不再次派发。客户端指定的编号至少保留五分钟，全部占用时新请求返回 503。超出保留范围后不能依靠旧编号去重。旧 Agent 可能忽略请求头，不能盲目重试。

## 值班诊断

- 单机页和指标显示 `alerts_queued`、`alerts_oldest_age_secs`、`alerts_dropped`、`spool_pending`、`spool_oldest_age_secs`、`spool_expired_total`、`spool_write_failures_total` 和 `spool_unavailable`。按 incident、目标、检查项与时间查重试和解除。渠道接收不能证明有人确认。磁盘确认失败时计数可能滞后，接收端要能处理重复。
- `alerts_oldest_age_secs` 取内存队列中最早的 `last_seen` 距当前的秒数，`spool_oldest_age_secs` 统计磁盘重投队列。内存计数不包含已出队的在途请求，磁盘计数在重投确认后更新。空队列在 JSON 中返回 null，Prometheus 中为 0，请结合数量判断。旧 Agent 不提供内存年龄。Fleet 管理员在连接通知诊断中可查 `queue_oldest_age_secs` 和 `oldest_age_secs`。
- 节点列表和详情的 `diagnostics` 区分 `queue_ms`、`request_ms`、`since_success_ms`、`refresh_ms` 和上报时的 `sample_age_ms`。推送节点没有拉取耗时。可选的 Server 顶层 `offline_webhook_env` 指向存放 HTTPS 或本机回环 HTTP 地址的环境变量。只在离线、恢复边沿生成事件，字段为 node、event、at、error、incident。内存队列上限 256，满时丢最旧项并计数。默认投递一次。为每个目的地配置独立的绝对路径 `offline_spool_dir` 后，失败事件写入其 `connectivity/pending.jsonl`，启动时及每 60 秒重试一批，7 天过期。接收端按节点、事件和时间去重，延迟通知应按原始时间排序。变更接收端前处理积压并切换目录。重试只覆盖已落盘的失败事件，Server 本身仍需独立探活。
- 无分组限制的管理员可查询 `GET /v1/diagnostics`。notifications 展示连接通知的排队、失败、过期、丢弃和写盘异常计数。数据库关闭时 archive 为空。查看队列深度、入队丢弃、写入未确认样本数、读取失败与最后成功时间。超时可能发生在数据库已提交之后，不能据此推断精确丢样数。
- 在 Web 的「操作核对」查看最近批次。普通操作员只能查看自己的授权批次，管理员仍受分组约束。查询 `GET /v1/actions/recent` 最多读取审计尾部 4 MiB、返回 64 批。遇到截断请查完整文件。操作返回头 `X-Batch-Id` 与审计的 batch_id 一致。`POST /v1/actions/{id}/review` 仅查询 Agent 回执并追加核对记录，不会再次派发动作。派发前即将节点操作编号写入批次意图，缺结果行时仍可按该编号查询。旧 Agent 无回执时人工核实。before 和 after 是 Server 最近的观测快照，evidence 才是 Agent 命令执行证据。

## 节点身份、保留和交接

独立物理机或虚拟机分配独立的 `node_id`，与 `group`、`effective_from` 同时配置。后者为本次分组归属生效的 UTC 秒数，不能晚于当前时间。保持 ID 和生效时间不变可在同组改名后继续查询历史。换机更换 ID，迁组更新组名和生效时间，原归属记录留在原归档键中。切换到显式身份后不自动合并仅按名称保存的历史。组内用量按稳定 ID 与 UTC 日期去重，跨格式切换仍需人工核对。

使用包含 `postgres` 功能的 Server 执行以下本地命令。停写后执行，使用尚不存在的输出目录。配置中环境变量名称会随文件保存，凭据另行安全交接。备份包含原始配置、审计和可能敏感的机器信息，应限制目录权限并使用受保护的存储。

```sh
monitor-server --config server.toml backup ./handoff
monitor-server verify ./handoff
monitor-server restore ./handoff ./restored --postgres-env SW_RESTORE_DATABASE
monitor-server --config ./restored/server.toml --check-config
monitor-server --config ./restored/server.toml --usage-group east --usage-month 2026-11
monitor-server --config ./restored/server.toml prune --group east --before 1735689600
```

- `backup` 按一致的数据库快照分页导出样本。清单记录格式、行数、时间和各文件的 SHA-256。启用连接通知重投时一并保存待投递文件，恢复到新目录内的 `retries` 子目录。文件校验只验证完整性，请另外核对备份来源。没有配置数据库时还原省略 `--postgres-env`。配置指向的审计文件需存在且可读。
- `verify` 离线核对摘要、数据库模式、行数、递增 ID 和样本结构。输出中的 `invalid_audit_lines`、`invalid_notification_lines` 标记不能解析成 JSON 对象的行数，原始行保持不变。异常行应在交接前复核。`--usage-month` 的 `days_without_samples` 列出整个 UTC 月缺少样本的日期，不据此推算停机或补记费用。
- `restore` 将审计路径改为新目录下的文件。离线备份与恢复无需已撤销的服务令牌，数据库读写仍需对应的数据库连接。新环境注入本地凭据后，启动前必须运行 `--check-config` 校验完整授权配置。目标数据库由指定的环境变量提供，必须为空且连接回环地址。还原保留原始 ID 和归档时间，校验后提交事务。恢复命令不会启动服务。还原失败时保留现场，核实数据库是否已提交，重新选择空目录。启用前重新配置凭据并检查清单、旧授权、升级适配器和外部通知地址。
- `prune` 缺省只统计指定组在截止时刻之前的记录。核对授权、保留要求、备份和预览后，显式加 `--apply` 才执行删除。按原参数再次预览核对剩余数量。无归属记录单独处理。
- 本机 journal 和告警队列不在 Server 备份内。分别为每台 Agent 停写并备份配置和整个数据目录。保留恢复所需的两代文件，失败通知按 7 天规则清理。为审计单独制定离线归档和销毁期，转储按实例和磁盘余量限制，处理完毕按授权销毁。
- 交接记录至少包含备份时间、恢复完成时间、样本行数、归档缺口、分组节点日差异和复核人。退出试点时撤销旧账号、Agent 与升级令牌、签名密钥及数据库权限。重启相应进程后验证原凭据被拒绝，确认导出物去向、销毁范围和例外保留项。上述凭据操作需由有权限的环境负责人实施。
