# 主机和服务排障

## 先启动只采集的 Agent

Linux、macOS 和 Windows 可用同一份 `agent.observe.toml`。该配置每 5 秒采集一次，监听本机回环，记录本地历史，不托管或重启业务进程，不向外推送。请在独立、可写的目录运行，避免与其他实例共用 data 目录。多人共用的机器应在启动前为控制面配置独立令牌。

源码目录中构建和检查配置：

```sh
cargo build --locked --release -p monitor-agent --features server,collect-deep-hardware --bins
./target/release/monitor-agent --check-config config/agent.observe.toml
./target/release/monitor-server --config config/server.example.toml --check-config
```

在两个终端分别运行下面的命令。Windows PowerShell 可使用相同的相对路径并给程序名加上 `.exe`。使用解压包时，程序和对应配置位于各自的包根目录，省去路径前缀。

```sh
./target/release/monitor-agent --config config/agent.observe.toml
./target/release/monitor-server --config config/server.example.toml
```

打开 [Agent](http://127.0.0.1:9170/ui) 和 [Server](http://127.0.0.1:9180/)。启用 Agent 令牌后，在 Server 的对应节点设置 `token_env`，启动 Server 前提供该环境变量。不要把令牌写入 URL。此示例没有业务目标，服务数为 0 是预期值。

| 部署环境 | 需要注意的事项 |
| --- | --- |
| Linux systemd | 数据和历史文件用绝对路径，确认服务账户可写。深度硬件采集依赖可见的 hwmon 设备。 |
| macOS launchd | 明确指定配置文件和数据目录。传感器可见性由硬件、系统和权限决定。 |
| Windows 服务 | 以服务账户核对路径和权限。服务版需打开 windows-service。SCM 目标按服务状态判断，缺少进程身份时不推算进程资源。 |
| Docker | `./docker-deploy.sh both-ui` 提供双端回环入口。容器内的文件系统、进程和网络范围可能不同于宿主机，overlay 可能只有容量信息。 |

## 从症状定位

1. **节点离线**。先查 Server 最近成功时间、连接错误和 Agent 的 `/health`。能访问后，再检查带认证的 `/ready` 和 `/v1/overview`。推送节点另查推送间隔、时钟和签名。
2. **在线但采样过期**。查看 `metrics.collection`。其中 `interval_ms` 是采集完成后等待的时间，`duration_ms` 是本轮采集耗时，`age_ms` 是 Agent 生成报告时的样本年龄。后两者基于单调时钟，单位为毫秒。年龄超过两倍间隔且超过 1 秒时，`stale` 为真。预热或基础采集器不可用时，`unavailable` 为真。检查降级原因、系统资源和 Agent 日志。控制面就绪不代表每个传感器都有数据。
3. **网络异常**。对照网卡的 MTU、累计收发包数和累计错误数。按同一网卡相邻样本比较，设备变化、重启或计数回退后重新建立基线。多网卡合计可能包含虚拟设备和回环流量。网络错误计数不能替代业务探针。
4. **服务异常退出**。按目标名或 PID 搜索，核对启动时间、退出码、运行时长、重启窗口和最近一次匹配采样。RSS 表示驻留内存，虚拟内存表示地址空间。进程 I/O 为系统提供的累计字节数，平台口径有差异。读写计数同时为零时无法区分未使用和不可用，保留缺失。退出前样本可能早于故障，短命进程可能没有样本。
5. **磁盘压力**。核对文件系统类型、只读标志、可用空间和读写趋势。只读标志不能证明服务账户具有写权限。单个设备没有 I/O 读数时，查看其他设备和系统日志。

## 记录与数据范围

| 位置 | 可用数据 |
| --- | --- |
| Agent 的 `/v1/overview` | `system` 包含系统和内核版本、架构、CPU 型号与核心数。磁盘、网卡和进程明细由拉取模式提供。 |
| Agent 的 `/metrics`、推送与 JSONL | `collection`、`host` 以及服务和告警计数。硬件明细不进入周期推送。JSONL 不写节点 IP。 |
| Agent 的 `/metrics/history?range=300&view=charts` | 最多 600 点，仅包含页面折线需要的值。省略 view 获取完整报告。过期或不可用时精简视图的 host 为 null。 |
| Server 的节点历史和 PostgreSQL | 保存采集状态及资源、服务摘要。采集异常时保留服务计数，主机曲线在缺测点断开。离线时不写成功样本。旧记录缺少采集状态时按未知处理。 |
| Agent 的 `/metrics?format=prometheus` | `service_watch_collection_*`、网卡 MTU 和包数、错误数、进程虚拟内存和累计 I/O。判断时先看 stale 和 unavailable。 |

本地 JSONL 文件按现有 10 MiB 软阈值轮转并保留上一代，保留时间取决于评估频率和每行大小。重启后历史接口从空环重新积累，JSONL 继续追加。系统信息可能揭示基础设施细节，导出排障材料前请检查并脱敏。

Server 顶层 `max_concurrent_polls` 默认为 32，范围 1 至 256。仅限制同时发出的拉取请求。持续超时的节点会占用名额，其他节点可能排队超过一个轮询周期。结合实际节点数、超时和最近成功时间调整。配置变更后重启 Server。推送心跳过期检测独立运行。
