# 主机和服务排障

## 先启动只采集的 Agent

Linux、macOS 和 Windows 可用同一份 `agent.observe.toml`。该配置每 5 秒采集一次，监听本机回环，记录本地历史，不托管或重启业务进程，不向外推送。请在独立、可写的目录运行，避免与其他实例共用 data 目录。多人共用的机器应在启动前为控制面配置独立令牌。

Windows 统一包和 Agent 包解压后可双击 `start-service.cmd`。脚本优先启动已注册的 `service-watch` 服务。未安装时，在前台运行同目录的 `monitor-agent.exe`，优先校验并使用 `config.toml`，缺少该文件时使用 `agent.observe.toml`。按 Ctrl+C 停止前台采集。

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

## 对照同一时刻的资源

在 Agent 的趋势区或 Server 的「全部趋势」选择时间窗口。移动指针或按住曲线可联动读取同一时刻的数值。先对照 CPU 和 1、5、15 分钟负载，再看可用内存、交换空间和磁盘读写。网络收发与磁盘读写各使用同一纵轴。各卡片独立缩放，跨卡片比较以数字为准。展开硬件明细可逐核查看利用率。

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

## 被监控 Server 内存异常

**Windows 首选 Private Bytes。** 在 Agent 和 Fleet 中查看每个业务进程的当前值、观测峰值与窗口增量。Working Set 只反映当前驻留页，可能随系统压力缩小。Private Bytes 表示该进程的私有提交量。持续增长是调查线索，不能单独证明泄漏。Windows 的进程字段为 `resources.private_bytes`，Prometheus 导出 `service_watch_process_private_bytes`。非 Windows 不用虚拟地址空间或 RSS 替代。旧 RSS 诊断仍可选，仅用于驻留量排查。

Windows 部署包附带 `private-memory-guard.ps1`。按目标运行 PrintCheck 生成独立飞书检查，Preview 验证后再 Install。默认每天当地时间 04:30 请求 Agent 回收。Dump、凭据和趋势文件均应置于受限本地目录，详见 Windows 部署指南。

先在 Agent 的监控目标或 Fleet 的「监控目标」中按名称或 PID 搜索。对比同一 PID **和启动时间**下的当前 RSS、连续观测峰值和最近 12 个有效样本的变化量。窗口长度显示实际经过的秒数。峰值从首次观测开始，进程换代、观测中断或 Agent 重启后可能重新开始。主机内存占用不能直接归因于某个进程。

### 开启按服务取证

在 Agent TOML 里添加以下独立表。键必须是已有的进程型 `[[service]]` 或 `[[watch]]` 的完整名称。数值仅演示语法，先按正常业务负载、批处理峰值和同机内存预算确定每个服务的阈值。修改后先做 `--check-config`，在维护窗口重启 Agent。热重载不会应用 collect 参数。

```toml
[collect.memory_threshold_mib]
gs = 4096
sns = 2048
```

- Windows 使用 `cmd.exe /c start /wait` 时，启动器和可见的直接子进程分别比较同一服务阈值。按 `evidence.process.identity` 核实真正越线的进程，`evidence.root` 是被监控的根进程。不合计父子 RSS，不递归识别孙进程。原生 SCM 目标没有进程身份，不能用此配置。
- 未设置阈值时仍有当前值、峰值和窗口变化，默认不写内存事件。设置后按字节比较，1 MiB = 1,048,576 字节。首次观测已超限同样留证。该功能不改变健康检查结果、不直接发送 Webhook、不触发杀进程或重启。已有的 `[[check]] kind = "process"` 中 `mem_threshold_mb` 仍按原健康检查和恢复策略运行。
- `type=memory` 的 `phase` 为 `high`（首次超过阈值）、`growth`（较上次高位事件再增长至少 25%）、`recovered`（回落至阈值的 90% 或以下）。在 90% 到 100% 之间保持先前状态，减少边界抖动。进程退出或采集缺失不代表回落。采样间隔内的短峰可能漏采。
- `evidence.samples` 是含触发点在内至多 12 个样本，记录时间、RSS、CPU、虚拟内存和系统提供的进程累计 I/O。`evidence.host` 是当时的主机资源摘要。事件走现有非阻塞 journal 队列和轮转，队列满时可能丢失。周期性指标与 Fleet 历史中的 `memory_high_processes` 只记录高位进程计数，不包含完整证据。只推送的节点需到 Agent 查询证据。

```sh
monitorctl journal --target gs --type memory --tail 30 --json
monitorctl status --json
```

比较相同进程身份下的多组高位记录，结合业务量、退出时间、主机可用内存和 Swap 判断。负载回落后 RSS 不降可能来自分配器保留页面、缓存或仍被引用的对象。虚拟内存变大也不一定增加驻留量。单凭这些记录不能确认泄漏。继续排查时应对照业务分配统计及受控的堆分析。此功能不自动生成内存转储，也不采集进程命令行或环境变量。
