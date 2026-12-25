# 统一运维平台部署与使用指南

本轮新增了节点身份、可选离线通知、管理员归档诊断和操作核对。建议先用隔离环境执行[备份、恢复与迁移流程](OPERATIONS.md)，再为既有节点配置 `node_id` 与 `effective_from`。

仅部署 Server 时，可直接使用[独立安装包](RELEASE.md)，解压后配置示例位于包根目录的 server.example.toml。

[架构设计](FLEET-DESIGN.md) · [单机使用指南](USAGE.md) · [本机只读联调](#本机只读联调) · [节点登记及分组](#节点登记及分组) · [用户、批量管理与审计](#用户批量管理与审计) · [事件与历史存储](#事件与历史存储) · [故障排查](#故障排查)

首次使用建议先运行本机只读示例。下文命令在仓库根目录执行，使用 POSIX shell。使用预编译程序时，可跳过构建并将程序路径换成实际安装位置。Server 和 Agent 的 TOML 文件分别维护。

## 部署方式

| 场景 | 运行程序 | 依赖 |
| --- | --- | --- |
| 单机监控 | `monitor-agent` | 本地配置及可写数据目录 |
| 集中看板 | `monitor-server` | 可选节点清单，允许空清单 |
| 集中拉取 | 管理机运行 Server，各业务机运行 Agent | 管理机能访问各 Agent 的控制面 |
| 主动上报 | 业务机 Agent 向 Server 发送签名指标 | 业务机能访问接收端，无需开放 Agent 入站端口 |

两个程序沿用现有工作区和包版本，各自构建、复制和启动。无需共享文件、数据库或消息队列。Server 默认只读，管理动作需显式启用。Agent 的检查、告警和恢复始终在本机执行。

### 仅部署 Agent

```bash
cargo build --release -p monitor-agent --bin monitor-agent
./target/release/monitor-agent --config service-watch.toml
```

启动前，按[示例](../config/config.example.toml)修改业务程序路径和检查项。仅验证联通时可将下面的最小配置保存为 `service-watch.toml`，无需托管任何业务进程。选择空闲端口和独立的数据目录，避免复用现有实例的数据。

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

## GPUI 本地桌面看板

在有图形会话的管理机上，可以用 [GPUI](https://github.com/zed-industries/gpui) 和 [GPUI Kit](https://github.com/longbridge/gpui-kit) 的原生窗口查看数据。Kit 使用官方 GPUI 后端。桌面功能默认关闭，已有 Server、Agent、Web 看板和常规部署包不需要图形环境。

### 已经在运行 Server

可从[发布工作流](https://github.com/houseme/service-watch/actions/workflows/release.yml)选择 `monitor-desktop` 获取独立查看器，或从平台统一包中直接使用，无需替换已安装的 Server。详见[各系统启动方法](RELEASE.md#桌面端与后台服务)。

在仓库根目录构建独立查看器。它只读取本机 Server 的 HTTP 或 HTTPS 接口，不启动 Agent，不接管已有 Server。默认地址是 127.0.0.1:9180。

```bash
cargo build --release --locked -p monitor-agent --bin monitor-desktop --no-default-features --features desktop
./target/release/monitor-desktop --connect 127.0.0.1:9180
```

macOS 用户可运行 `./scripts/package-desktop-macos.sh`，再双击 `target/release/Service Watch.app`。该脚本需要 jq 和本机开发工具，生成本地临时签名的应用，未做分发公证。双击使用默认地址。端口不同时通过命令行指定。关闭独立查看器不会停止 Server。

### 同时启动 Server 和桌面窗口

```bash
cargo build --release --locked -p monitor-agent --bin monitor-server --no-default-features --features desktop,postgres
./target/release/monitor-server --config config/server.example.toml --desktop
```

这会启动一个新的 Server 和同一进程中的窗口。关闭窗口会同时停止这次启动的 Server。已有实例占用端口时，请用独立查看器。示例会轮询本机 9170 端口，需先启动 Agent 才有主机数据。不指定配置时初始清单为空。去掉 `--desktop` 仍可运行无窗口模式。

### 查看和排障

- Server 启用用户认证时，在窗口中输入 Server 用户令牌，或在启动前提供 `SERVICE_WATCH_SERVER_TOKEN` 环境变量。建议使用 viewer 角色，不要使用 Agent 的控制令牌。查看器只接受回环 IP，禁用代理和重定向。
- 每 5 秒自动读取节点、事件、所选节点详情及历史。点击状态卡筛选，输入节点名、分组或 IP 片段搜索，点击节点切换右侧详情。右栏可滚动查看最近事件、目标健康和磁盘空间。
- CPU 或严重检查数趋势展示最近 48 个样本。推送节点只提供运行指标。历史查询失败时仍保留可用的实时数据，断连时提示数据可能过期，认证失效时清空已显示的快照。
- 桌面端只请求最近 12 条事件和 48 条采样。旧版 Server 对 limit 返回 400 时，查看器会去掉该参数重试一次；鉴权失败时立即清空数据。
- 原生窗口只读。重启、配置切换和升级等写操作继续在已有 Web 看板或管理 API 中完成。

## 本机只读联调

在未运行其他实例的测试机上，使用上面的最小 Agent 配置和仓库自带的 [Server 配置](../config/server.example.toml)。以下过程不会启动或重启业务服务。

1. 在第一个终端校验并启动 Agent。

   ```bash
   ./target/release/monitor-agent --check-config service-watch.toml
   ./target/release/monitor-agent --config service-watch.toml
   ```

2. 在第二个终端使用节点清单启动 Server。若已运行空清单实例，先停止该实例以释放 9180 端口。

   ```bash
   ./target/release/monitor-server --config config/server.example.toml --check-config
   ./target/release/monitor-server --config config/server.example.toml
   ```

3. 在第三个终端检查两端。以下命令适用于尚未配置访问令牌的本机示例。

   ```bash
   curl -fsS http://127.0.0.1:9170/ready
   curl -fsS http://127.0.0.1:9170/v1/overview
   curl -fsS http://127.0.0.1:9180/v1/nodes
   curl -fsS http://127.0.0.1:9180/v1/nodes/local/history
   ```

4. 等待一次成功轮询，确认清单中 `local` 的 `state` 为 `online`，`last_success` 非空。示例没有业务目标，目标数为 0 属于正常结果。打开[节点总览](http://127.0.0.1:9180/)，点击节点名，查看趋势图和快照。
5. 仅在这个测试环境验证断连。用 Ctrl+C 停止 Agent，下一次轮询失败后节点应显示离线。重启 Agent 后节点应恢复在线。停止 Server 后，第一条命令仍应返回 Agent 就绪。最后停止测试进程。

## 看板日常操作

1. **排查异常**。节点总览默认将离线节点排在最前。点击统计卡切换筛选，或直接按名称、分组、连接状态筛选。统计卡随搜索和分组变化。“在线异常”是在线节点的子集，包括 Agent 未就绪、服务待就绪、警告或严重检查以及 Fatal 锁定。单纯资源使用率高不会计入该数值。
2. **查看详情**。点击节点名进入独立只读页，或点击行末箭头在侧栏快速预览。侧栏中的“独立查看”也可打开该节点的完整页面。按概况、趋势、监控目标、资源和原始数据查看。离线时上次成功的数据仍可查阅。签名推送节点仅有运行指标。启用 PostgreSQL 后，可从趋势区翻阅更早记录并返回最新样本。
3. **追踪变化**。从最近事件进入事件记录，按节点、分组和事件类型筛选。事件表示记录当时的状态，点击后打开的是该节点最近一次快照。右上角可暂停自动刷新，或选择 5 秒、15 秒、1 分钟。该操作只改变浏览器查询频率。
4. **批量操作**。操作员或管理员可勾选获授权的节点，点击“批量操作”，选择动作、填写目标或版本，核对节点与参数后确认执行。变更筛选和排序会清空选择。提交后按节点查看结果，已入队的动作仍需核实。内置升级器与外部适配器混选时不显示升级选项。

可直接收藏节点地址，例如 [本地节点详情](http://127.0.0.1:9180/nodes/local)。同一页面内切换节点、返回总览或点击“刷新”会沿用当前会话。整页重载或从书签重新打开时，启用认证的 Server 会要求重新输入看板令牌，登录后仍停留在该节点。令牌不会写入链接或浏览器存储。节点不存在和超出授权分组时显示相同提示。

服务端直接提供页面、样式和脚本，无需额外部署前端服务。反向代理应将 `/`、`/nodes/*`、`/fleet.css`、`/fleet.js` 和所需的 `/v1/` 接口转发至 Server。独立页只读取会话、指定节点的详情及趋势历史，无需转发 Agent 端口或提供 Agent 令牌。离开共享终端前请退出。

## 跨主机接入

1. Agent 需要包含默认的 `control-http` 功能及新增的 `GET /v1/overview`。在 Agent 的 `[control]` 配置内网监听地址、`tls_cert`、`tls_key` 和独立的 `token`。只允许管理机访问该端口。
2. 在管理机配置同一令牌对应的环境变量。现有 Agent 的控制令牌也能执行管理操作，应按管理凭据保护。只读模式下 Server 仅发送 GET，不返回控制端点、令牌或请求头。节点详情与列表含 Agent 上报的网卡 IP，请限制读取范围。
3. 在 Server 配置中为每台 Agent 增加一个节点。名称唯一，限 1 到 64 个 ASCII 字母、数字、点、连字符或下划线，不能单独使用 `.` 或 `..`。

```toml
listen = "127.0.0.1:9180"
interval_secs = 10

[[nodes]]
name = "orders-01"
url = "https://orders-01.example.org:9170"
token_env = "ORDERS_01_AGENT_TOKEN"
```

非回环节点要求 HTTPS 和 token_env，证书须由管理机信任且匹配主机名。仅回环 IP 允许 HTTP。URL 只填源地址，不接受路径前缀、查询参数或内嵌凭据。连接不跟随重定向，不使用系统代理。可在每个节点及其升级器上分别配置 `tls`，原生支持私有 CA 和双向认证，详见 [TLS 部署指南](TLS.md)。

看板默认只监听回环地址。容器内可显式启用 `allow_non_loopback = true` 并配置用户认证，见 [Docker 部署](DOCKER.md)。默认未配置用户时，本地用户无需登录即可读取所有节点数据。跨机访问可用 SSH 端口转发，在 Server 顶层配置原生 HTTPS，或由带身份认证的反向代理提供 HTTPS。不要直接公开看板。

## 接口和故障处理

| Server 路径 | 含义 |
| --- | --- |
| GET / | Web 看板，支持令牌登录、分组筛选、事件及历史查看 |
| GET /nodes/{name} | 可收藏的独立只读页，页面框架公开，数据由下方的节点详情和历史接口鉴权 |
| GET /health | Server 本身存活，空清单或节点离线仍返回 200 |
| GET /v1/session | 当前用户的 name 和 role，限定账号另有 groups。未配置用户时，name 为 null，role 为 viewer |
| GET /v1/report | 当前授权范围的运营快照，支持单组过滤，例如 `?group=east` |
| GET /v1/nodes | 节点摘要、最近成功时间、连接状态及错误类别。managed、builtin_updater 和 push 分别标识可管理节点、内置升级器和推送模式 |
| GET /v1/nodes/{name} | 最近一次成功的 overview 或 pushed、最近成功时间及当前错误。未知节点返回 404 |
| GET /v1/nodes/{name}/history | limit 取 1 至 720，默认 720。数据库模式支持 before_id 翻页 |
| GET /v1/events | limit 取 1 至 1024，默认 1024，返回最近的连接和告警计数变化 |
| GET /v1/versions | 已登记的配置版本名和外部适配器版本名，不返回本机路径 |
| POST /v1/heartbeat/{name} | 接收 Agent 签名指标，成功返回 204 |
| POST /v1/actions | 按角色和节点授权执行批次，逐项检查结果 |

拉取式节点首次立即拉取，此后每 2 至 3600 秒拉取一次，默认 10 秒。最多 256 个节点，每节点最多一个在途周期轮询请求。请求超时取 5 秒和轮询间隔减 1 秒的较小值。每份响应上限 1 MiB。

- `pending` 表示首次请求尚未完成。成功时为 `online`，业务健康还要看 ready、检查和恢复状态。
- 拉取失败立即标记为 `offline`。这只代表本轮采集失败。查看 error 区分网络或 TLS 异常、鉴权失败、旧 Agent 不支持接口、响应过大或格式异常。
- 失败时保留上次成功值，必须结合状态及 last_success 使用。恢复后自动覆盖。Server 重启清空内存缓存，可选 PostgreSQL 保留指标历史。看板每 5 秒读取缓存，不会额外轮询 Agent。
- Agent 的 overview 组合最近一次状态、运行指标、硬件和进程采样。不同来源的更新时间可能不同，sampled_at 是硬件采集时间。时间字段沿用 SystemTime 的 secs_since_epoch 和 nanos_since_epoch。

## 服务恢复和退出核对

节点显示「待就绪」时，打开概况查看优先列出的异常目标，再进入「监控目标」核对当前 PID、等待依赖、重试时间、窗口预算及最近一次意外退出。签名推送提供聚合计数，按服务核查退出码与采样需要拉取模式或直接查询 Agent。详见[退出诊断](USAGE.md#exit-diagnostics)。

事件列表记录待就绪数的变化和连续在线样本间新增的意外退出次数。首次接入、离线恢复或计数下降时不推断新增次数。节点已恢复时，过去的意外退出记录仍可查询。节点离线时请核对最近成功时间。

## 按 IP 核对节点

Web 和桌面看板支持按 IPv4、IPv6 片段搜索。Web 列表优先展示命中的地址，点击节点查看全部上报地址。拉取节点的「资源」页还能按网卡核对。离线节点保留上次成功值，请同时核对 `state` 和 `last_success`。批量操作仍按节点名执行。

以下示例适用于本机无鉴权的 Server。启用用户认证时沿用 Bearer 令牌。

```bash
curl -fsS 'http://127.0.0.1:9180/v1/nodes?ip=192.0.2.10'
curl -fsS 'http://127.0.0.1:9180/v1/nodes?ip=2001:db8::1'
```

- `ip` 按地址值精确匹配，返回所有匹配节点，无匹配返回空数组，格式错误返回 400。旧版 Server 可能忽略查询参数，请先升级 Server。
- Agent 状态页和 `monitorctl metrics` 显示本机地址摘要。Server 列表字段为 `node_ips`，详情对应 `overview.metrics.node_ips` 或 `pushed.node_ips`。旧 Agent 或无可用地址时摘要为空，页面显示「—」。`monitorctl dump-snapshot` 的 `hardware.networks[].ips` 包含各网卡原始地址。
- 地址来自 Agent 所在网络环境，可能包含容器、VPN、虚拟网卡或链路本地地址。摘要排序去重，排除回环、未指定、多播和 IPv4 有限广播地址。不能据此推断公网出口、管理地址或唯一身份。
- 签名推送到路径以 `/v1/heartbeat/{name}` 结尾的接收端时，最多发送排序后的前 256 个地址，以控制心跳大小。代理改写路径时请保留该后缀。其他指标推送、指标历史和 Prometheus 标签不携带新增地址字段。

## 查看资源与排查异常

详见[跨平台诊断指南](DIAGNOSTICS.md)。节点在线但 Agent 采集过期或不可用时，列表保留连接状态并标为需关注。主机读数不再参与实时排序，服务计数仍可用。Server 的 `max_concurrent_polls` 控制并发拉取，默认 32，允许 1 到 256。

- **资源速览**位于 Web 首页节点列表下方。可从筛选结果中选择一个节点，对照最近 30、60 或 120 次成功采样的 CPU、内存、磁盘和网络。默认 60 次。打开「全部趋势」查看更长历史。每次只查询所选节点的历史，详细页面关闭后恢复速览更新。
- **联动读数**。在任意图表上移动指针或触摸时，同组图表会对齐到最近的同一条采样。均值为图中有效点的算术均值，峰值是可见点最大值。缺测值不计入统计，时间倒退或相邻记录间隔超过当前图中正间隔中位数的三倍时折线断开。采样或降采样可能漏掉短峰。
- **节点总览**支持按 CPU、内存、磁盘最高占用、网络接收或发送速率排序。离线节点不参与实时资源排名。打开节点查看最近成功时间和采样时间。
- **趋势**按主机资源、磁盘与网络、服务与告警分组。切换 5 分钟、15 分钟或 1 小时，可查看当前页最后一个样本之前的对应时间段。实际覆盖时间受采样间隔和每页 720 条上限约束。已启用归档时可切换到更早一页。移动指针查看采样时刻与数值。
- **监控目标**可按名称、检查项或 PID 搜索，配合「需关注」查看告警及恢复中的目标。节点只做签名推送时，查看汇总和趋势，逐目标数据需要拉取模式。
- **Agent** 用浏览器访问 `/ui`。可暂停或手动刷新、展开硬件明细、切换最长两小时的本地趋势。容器若未提供磁盘读写计数、温度或深度传感器，页面显示缺失并在硬件明细中说明原因。不要用零补齐缺失值。

RSS 高位进程会出现在「需关注」筛选和事件记录中。节点历史中的 `services.memory_high_processes` 是每次成功上报的当前数量。已恢复的短时峰值可能只保存在 [Agent 本地诊断日志](DIAGNOSTICS.md#被监控-server-内存异常)。

## 主机资源与服务历史

Agent 的 `/v1/overview` 返回逐核 CPU、逐盘和逐网卡数据。Web 看板的「目标」页按 PID 与非零启动时间匹配进程，沿用 Agent 的 2 秒容差，展示 CPU、RSS、运行时长和恢复状态。匹配失败时等待下一次采样。推送模式只提供摘要。

| 查询位置 | 字段 | 时间含义 |
|---|---|---|
| Agent 的 /metrics 和签名心跳 | host | sampled_at 是硬件采集时间，host.uptime_secs 是主机运行秒数，顶层 uptime_secs 是 Agent 运行秒数 |
| Agent 的 /metrics/history 与 JSONL | report.host | 外层 at 分别表示评估时间与写入任务消费时间 |
| Server 的 /v1/nodes/{name}/history 与 PostgreSQL | host、services | at 是中心接收时间，多条记录可能复用同一次采样 |

- load_average 按 1、5、15 分钟排列。内存和 Swap 使用字节。温度取本轮有效读数中的最高摄氏度。磁盘占用按 100 × (总量 − 可用量) / 总量计算，跳过容量无效的盘。
- 每秒速率用累计字节差除以两次采集的单调时钟间隔。首次采集、新设备、设备消失后重新出现或计数回退时，对应方向为空。磁盘读写累计值同时为零时，无法区分平台不支持和未发生 I/O，保守标为缺失。单次 dump-snapshot 无速率基线。
- 磁盘读写各取有效设备最大值，可能来自不同设备。网络对有有效速率的接口求和，包含回环、网桥及虚拟接口，可能重复统计同一流量。任一方向完全缺测时显示「—」。容器部署看到的资源范围取决于系统暴露给 Agent 的视图。
- services 记录服务总数、存活、待就绪、启动尝试（含首次）、意外退出和启动失败。累计值会随 Agent 重启或目标配置变化回退。事件只记录相邻成功观测间的正增量，首次连接、断线恢复和计数回退不补算。
- 旧记录没有 host 或 services，读取时保留缺失。历史摘要不含设备名称、进程命令行和地址。原有 JSONL 轮转阈值不变，单条记录变大后同等磁盘空间保留的样本数会减少。所有已配置的指标接收端都会收到新增主机摘要。

本机无鉴权时，可在两个采集周期后对照以下输出。

```bash
curl -fsS http://127.0.0.1:9170/v1/overview | jq '.metrics.host'
curl -fsS 'http://127.0.0.1:9180/v1/nodes/local/history?limit=2' | jq '.[] | {at,host,services}'
```

## Prometheus

直接抓取 Agent 的 `/metrics?format=prometheus`。新增的 `service_watch_` 指标覆盖主机运行时间、负载、全局与逐核 CPU、可用内存、Swap、磁盘容量及读写速率、网卡收发字节及速率（bytes_per_second）、温度、风扇、电压和已监控进程的 CPU 与内存。缺失值不输出。网卡 interval_bytes 是两轮采集之间的增量，不是累计计数器。设备标签包含采集序号和名称，排序变化会改变序号。进程标签为 PID，重启或复用时可能变化。JSON /metrics 和签名心跳的可选地址字段见上节。

## 节点登记及分组

拉取模式为每个 `[[nodes]]` 添加 `group = "east"` 即可分组。同一管理机可同时接收只上报指标的节点，不需要从管理机访问这些节点的控制端口。

1. Server 顶层设置 `enroll_from_env = true` 和 `interval_secs = 10`。启动前为每台节点单独设置环境变量 `SW_ENROLL_east__edge01` 这样的随机密钥，其中双下划线分隔组名和节点名。Server 启动时读取授权名单，最多 256 个节点，含静态清单。也可用没有 url 的 `[[nodes]]` 指定 name、group 和 push_secret_env。不同上报节点不可共用密钥。
2. Agent 复用原有指标推送任务。将下例中的 secret 替换为与该节点对应的密钥，限制配置文件的读取权限。跨主机可在 Server 开启 HTTPS，Agent 通过 `metrics.tls` 验证私有 CA 或提供客户端证书。使用反向代理时只转发所需接口。
3. 首次签名正确且时间有效的推送会自动登记该节点。它会出现在分组看板中，详情的 pushed 字段包含运行指标。此模式提供主机摘要，无逐设备详情、业务目标明细或远程写权限。Agent 原有指标推送只有一个目的地址。

```toml
[collect]
interval = "5s"

[metrics]
enabled = true
interval = "10s"
timeout = "3s"
url = "https://fleet.example.org/v1/heartbeat/edge01"
secret = "replace-with-a-unique-random-secret"
```

心跳使用原始请求体的 HMAC 签名，最大 16 KiB。同步两端时钟，采集周期应短于推送周期，推送周期建议等于 Server 的 interval_secs。last_collect_at 必须递增，不能超过当前时间 30 秒或早于三个轮询周期。相同采样重复到达返回 409。Server 每轮检查超时，连续三个周期无新样本后在下一次检查时标记离线。重启后内存中的时间水位清空。

## 用户、批量管理与审计

以下配置是独立示例，顶层选项应放在所有表之前。用户令牌、Agent 控制令牌和签名密钥应分别生成。配置 users 后，数据 API 要求 Bearer 令牌，页面框架和健康检查仍公开，心跳独立验签。看板令牌只保存在当前页面内存中。省略 `groups` 的账号保留全清单权限。

```toml
listen = "127.0.0.1:9180"
audit_path = "/var/lib/monitor-server/actions.jsonl"

[config_versions]
green = "/etc/service-watch/green.toml"
blue = "/etc/service-watch/blue.toml"

# [upgrade_adapters]
# "1.0.0" = "/usr/local/libexec/deploy-monitor-agent"

[[users]]
name = "observer"
role = "viewer"
token_env = "SW_VIEW_TOKEN"
groups = ["east"]

[[users]]
name = "oncall"
role = "operator"
token_env = "SW_OPERATOR_TOKEN"
groups = ["east"]

[[users]]
name = "release"
role = "admin"
token_env = "SW_ADMIN_TOKEN"

[[nodes]]
name = "orders-01"
group = "east"
url = "https://orders-01.example.org:9170"
token_env = "ORDERS_01_AGENT_TOKEN"
managed = true
```

| 角色 | 权限 |
| --- | --- |
| viewer | 查询清单、节点、历史、事件和版本名 |
| operator | 另可执行 check 和 restart |
| admin | 另可执行 reset、deploy 和 upgrade |

显式分组列表只能填写已配置的非空组名，区分大小写。空列表、重复、未知组和通配符会导致配置检查失败。限定账号看不到未分组节点。升级 Server 后请核对 `/v1/session` 的分组。

授权范围同时约束列表、IP 检索、详情、历史、事件、报告和管理动作。组外详情或历史返回 404，混合授权批次整批返回 403。限定分组的只读用户和操作员看不到版本目录。管理员仍能使用全局版本目录，配置路径、升级适配器、审计和数据库在同一 Server 内共享。严格隔离的客户请分别部署。

未配置用户时禁止所有管理动作。管理员和操作员需要 audit_path。目标必须显式配置 managed 和 token_env，且至少有一个覆盖该节点的操作员或管理员。若仅预留管理权限，请先补齐授权或关闭 managed。管理节点名及升级版本不能以连字符开头。请在首次操作前准备好可写审计目录。systemd 示例通过 StateDirectory 提供 /var/lib/monitor-server。按实际容量安排外部归档。

`GET /v1/versions` 返回已登记的配置及外部适配器版本名。向 `POST /v1/actions` 提交 JSON，例如在管理机上触发立即检查。

```bash
curl --fail-with-body -H "Authorization: Bearer $SW_OPERATOR_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"nodes":["orders-01"],"action":"check","target":"orders"}' \
  http://127.0.0.1:9180/v1/actions
```

- check、restart、reset 使用 target。目标名使用 1 到 64 个字母、数字、点、连字符或下划线，不能单独使用点或双点。执行前确认业务影响。Agent 保留自身的恢复策略和 attach 边界。
- deploy 使用 `{"nodes":["orders-01"],"action":"deploy","version":"green"}`。管理员预先把对应的文件部署到每台 Agent，Server 仅下发已登记的版本选择。Agent 按已有 reload 契约校验并热更新检查、服务和 watch 拓扑。切回 blue 可重新加载既有版本。不会改写启动配置，需另行管理重启后的默认版本。
- 使用[内置升级器](UPDATER.md)时，节点配置 updater，支持 GitHub 最新正式版、指定清单或固定下载链接。Server 可指定 latest 或具体版本，同一批次只解析一次 latest。
- 使用外部适配器时，upgrade 请求示例为 `{"nodes":["orders-01"],"action":"upgrade","version":"1.0.0"}`。管理员在 Server 预装部署程序，固定绝对路径，参数依次为节点名、版本名。程序以 Server 用户运行，清空环境，关闭标准输入输出，不经过 shell。请使用受信任且不允许服务用户修改的可执行文件，由它完成制品验证、安装、重启和必要的回滚。
- 升级前确认节点就绪及现有版本，版本一致则跳过。外部部署程序限时 120 秒，退出成功后最多再等 60 秒，直接回查就绪状态和版本。失败、超时或未验证会停止后续升级，剩余节点返回 not_attempted。超时后应核查外部部署任务是否仍在执行。
- 每批 1 至 32 个不同节点，整批先校验再串行执行。并发批次返回 409。审计先写意图并同步落盘，再按节点写结果。审计写失败返回 503，已执行的动作不会撤销。客户端断开后已接收的任务仍可继续。queued 只表示 Agent 已入队，unknown 表示请求结果未知。请核对状态和 Agent 日志后再决定是否重试。

## 运营报告与用量核对

Web 的“运营报告”默认沿用当前分组。列表搜索、状态和分页不影响报告。可另选分组、更新快照、下载 JSON 或打印为 PDF。向单个团队交付前核对标题与分组。报告不含节点名、IP、令牌或进程明细。

```bash
curl -fsS -H "Authorization: Bearer $SW_VIEW_TOKEN" 'http://127.0.0.1:9180/v1/report?group=east'
```

- 省略 `group` 查询全部授权分组。全局账号用 `?group=` 查未分组节点。不存在或未授权的分组返回 404。未知查询参数返回 400。
- `configured` 包括未收到首次有效心跳的授权清单项，可能大于页面可见节点数。`connected_once` 表示 Server 本次运行期间至少接入一次。`online + offline + pending = configured`，其中 pending 为等待首次结果。服务、异常和锁定数只汇总当前在线节点。
- 断连和重连统计首次接入后的连接变化。意外退出和启动失败只累计连续在线样本的非负增量。Server 重启会重置观测期，Agent 计数回退、失联或轮询间隔内的变化可能造成漏记。不据此计算业务 SLA。
- 托管试点另用本地 `--usage-group` 和 `--usage-month` 按归档时间核对 UTC 节点日，示例见[试用与交付](PILOT.md)。只需含 `postgres_env` 的独立配置和可读归档的数据库账户。命令直接访问数据库，不经过 Web 用户授权，运行环境和输出仅限受信运维人员。无记录时无法区分未接入、错误组名及数据缺失。查询限时 30 秒，建议在低峰或专用只读副本执行。

## 事件与历史存储

事件与历史查询均可传 `?limit=N`，只取最新 N 条，按旧到新返回。超出各自范围返回 400。数据库查询同时提供 before_id 时先排除该 ID 及更新的记录，再截取最新 N 条。

`GET /v1/events` 按时间顺序返回最近 1024 条连接、就绪、采集状态、告警与待就绪计数变化，以及意外退出和启动失败增量，供看板显示。计数相同的不同故障需要查看 Agent 明细。事件保存在内存，告警通知及重试继续由 Agent 负责。

`GET /v1/nodes/{name}/history` 默认返回最近 720 个成功样本。Web 看板绘制主机资源、服务运行与恢复计数、严重检查数，显示可用采样点，不对离线时段补零。

需要跨重启历史时，使用含 postgres 功能的 Server。没有数据库时省略 postgres_env 即可。Agent 不依赖数据库客户端。

```bash
cargo build --release -p monitor-agent --bin monitor-server --no-default-features --features postgres
```

在 Server 顶层增加 `postgres_env = "SW_DATABASE"`。该变量使用 PostgreSQL 连接字符串，例如 `host=127.0.0.1 port=5432 user=service_watch dbname=service_watch`。未配置 `postgres_tls` 时仅允许单个回环 IP。启用 `postgres_tls` 后要求加密和证书校验，可使用与证书匹配的单个数据库主机名或 IP。请使用专用数据库和账户。首次使用创建 service_watch_samples 表及索引，需相应权限。

启用后接口读取数据库，按 archive_id 升序返回最近 720 个样本。使用最早一条的 archive_id 作为 `?before_id=1234` 可向前翻页。命名分组的新记录在 node 列使用 `组名/节点名`，未分组仍使用节点名。限定账号只读当前组键，全局账号还可读同名旧记录。换组后原组记录不会转给新组。不要复用节点名。请更新依赖旧键的外部查询，回退旧 Server 时将看不到新组键数据。保留期由数据库管理员按 recorded_at 管理。归档使用独立的 1024 项有界队列，故障或过载可能丢样本；历史查询不可用时返回 503，实时看板和本机恢复继续工作。审计、用户、事件和节点清单不在此表中。

## 故障排查

先确定错误来自哪个端点。Server 返回的 HTTP 状态表示本次 API 调用的结果，节点清单中的 error 表示最近一次采集的结果，批量响应中的值表示每个节点的处理结果。

| 现象 | 建议检查顺序 |
| --- | --- |
| 看板能打开，清单为空 | 确认启动时传入了 Server 配置。清除分组筛选。上报节点要等首次有效心跳才出现在列表中 |
| 数据 API 返回 401 | 核对 Server 的用户令牌。该令牌与 Agent 的控制令牌分别配置 |
| 拉取显示 unauthorized 或 unsupported | 前者检查 token_env 与 Agent token 是否一致。后者在 Agent 上核对是否提供 GET /v1/overview |
| 拉取显示 tls_error | 检查 CA、证书有效期、主机名或 IP、客户端证书和信任链。握手未完成时不能用更换 Bearer 令牌解决 |
| 拉取显示 unreachable、http_error、incomplete、oversized 或 invalid_report | 依次核对连接与 TLS、响应状态、传输完整性、1 MiB 大小限制和响应结构 |
| 心跳返回 401、409 或 422 | 401 检查节点名、密钥及代理是否改写请求体。409 检查时钟偏差与重复采样。422 检查 last_collect_at 是否存在 |
| 管理请求返回 403 或 409 | 403 核查角色、managed 和全部目标节点。409 表示另一个批次正在执行 |
| 管理请求返回 503 或客户端超时 | 先查审计文件中的 intent 和各节点 result，再查 Agent 的 /v1/journal 与 /status。部分操作可能已执行，避免直接重发 |
| 历史查询返回 400 或 503 | 400 检查查询参数及是否在内存模式使用 before_id。503 检查 PostgreSQL 连通性、建表权限以及 Server 的归档错误日志 |
| 升级未继续 | preflight_failed 表示升级前无法确认就绪及版本。adapter_failed 或 adapter_timeout 需检查部署程序。unverified 表示尚未确认目标版本与就绪状态。先核查该节点，再处理 not_attempted 节点 |

### 如何核对管理结果

以 orders-01 为例，在配置了相应环境变量的可信终端上分别查询两端。将示例地址换成实际地址。

```bash
curl -fsS -H "Authorization: Bearer $SW_VIEW_TOKEN" \
  http://127.0.0.1:9180/v1/nodes/orders-01
curl -fsS -H "Authorization: Bearer $ORDERS_01_AGENT_TOKEN" \
  'https://orders-01.example.org:9170/v1/journal?tail=20'
```

检查目标健康和恢复状态时看 overview.status.targets。配置切换后，还要通过 Agent 的 GET /v1/config 核对生效配置及日志中的加载结果。升级后核对 overview.agent_version 和 overview.status.ready。若节点已离线，请结合 last_success 判断快照是否仍可用于本次核验。
