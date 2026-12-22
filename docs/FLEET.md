# 统一运维平台部署与使用指南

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

在仓库根目录构建独立查看器。它只读取本机 Server 的 HTTP 接口，不启动 Agent，不接管已有 Server。默认地址是 127.0.0.1:9180。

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
- 每 5 秒自动读取节点、事件、所选节点详情及历史。点击状态卡筛选，输入节点名或分组搜索，点击节点切换右侧详情。右栏可滚动查看最近事件、目标健康和磁盘空间。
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

1. **排查异常**。节点总览默认将离线节点排在最前。点击统计卡切换筛选，或直接按名称、分组、连接状态筛选。统计卡随搜索和分组变化。“在线异常”是在线节点的子集，包括未就绪、严重检查数大于零或存在 Fatal 锁定的节点。单纯资源使用率高不会计入该数值。
2. **查看详情**。点击节点名打开侧栏，按概况、监控目标、资源和原始数据查看。离线时上次成功的数据仍可查阅。签名推送节点仅有运行指标。启用 PostgreSQL 后，可从趋势区翻阅更早记录并返回最新样本。
3. **追踪变化**。从最近事件进入事件记录，按节点、分组和事件类型筛选。事件表示记录当时的状态，点击后打开的是该节点最近一次快照。右上角可暂停自动刷新，或选择 5 秒、15 秒、1 分钟。该操作只改变浏览器查询频率。
4. **批量操作**。操作员或管理员可勾选获授权的节点，点击“批量操作”，选择动作、填写目标或版本，核对节点与参数后确认执行。变更筛选和排序会清空选择。提交后按节点查看结果，已入队的动作仍需核实。内置升级器与外部适配器混选时不显示升级选项。

服务端直接提供页面、样式和脚本，无需额外部署前端服务。反向代理应同时转发 `/`、`/fleet.css`、`/fleet.js` 和所需的 `/v1/` 接口。配置用户时，输入的是 Server 访问令牌。离开共享终端前请退出。

## 跨主机接入

1. Agent 需要包含默认的 `control-http` 功能及新增的 `GET /v1/overview`。在 Agent 的 `[control]` 配置内网监听地址、`tls_cert`、`tls_key` 和独立的 `token`。只允许管理机访问该端口。
2. 在管理机配置同一令牌对应的环境变量。现有 Agent 的控制令牌也能执行管理操作，应按管理凭据保护。只读模式下 Server 仅发送 GET，不记录令牌，也不通过 API 返回节点地址或请求头。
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

看板默认只监听回环地址。容器内可显式启用 `allow_non_loopback = true` 并配置用户认证，见 [Docker 部署](DOCKER.md)。默认未配置用户时，本地用户无需登录即可读取所有节点数据。跨机访问可用 SSH 端口转发，或由带身份认证的反向代理提供 HTTPS。不要直接公开看板。

## 接口和故障处理

| Server 路径 | 含义 |
| --- | --- |
| GET / | Web 看板，支持令牌登录、分组筛选、事件及历史查看 |
| GET /health | Server 本身存活，空清单或节点离线仍返回 200 |
| GET /v1/session | 当前用户的 name 和 role。未配置用户时，name 为 null，role 为 viewer |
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

## Prometheus

直接抓取 Agent 的 `/metrics?format=prometheus`。新增的 `service_watch_` 指标覆盖主机 CPU 和内存、磁盘容量及可用空间、网卡收发字节、温度、风扇、电压和已监控进程的 CPU 与内存。缺失值不输出。网卡 interval_bytes 是两轮采集之间的增量，不是累计计数器。设备标签包含采集序号和名称，排序变化会改变序号。进程标签为 PID，重启或复用时可能变化。原 JSON /metrics 及推送协议保持不变。

## 节点登记及分组

拉取模式为每个 `[[nodes]]` 添加 `group = "east"` 即可分组。同一管理机可同时接收只上报指标的节点，不需要从管理机访问这些节点的控制端口。

1. Server 顶层设置 `enroll_from_env = true` 和 `interval_secs = 10`。启动前为每台节点单独设置环境变量 `SW_ENROLL_east__edge01` 这样的随机密钥，其中双下划线分隔组名和节点名。Server 启动时读取授权名单，最多 256 个节点，含静态清单。也可用没有 url 的 `[[nodes]]` 指定 name、group 和 push_secret_env。不同上报节点不可共用密钥。
2. Agent 复用原有指标推送任务。将下例中的 secret 替换为与该节点对应的密钥，限制配置文件的读取权限。跨主机由可信 HTTPS 反向代理转发到 Server 的回环端口。请仅转发所需接口。
3. 首次签名正确且时间有效的推送会自动登记该节点。它会出现在分组看板中，详情的 pushed 字段包含运行指标。此模式无硬件详情、业务目标明细或远程写权限。Agent 原有指标推送只有一个目的地址。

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

以下配置是独立示例，顶层选项应放在所有表之前。用户令牌、Agent 控制令牌和签名密钥应分别生成。配置 users 后，数据 API 要求 Bearer 令牌，页面框架和健康检查仍公开，心跳独立验签。看板令牌只保存在当前页面内存中。权限作用于整个清单，group 仅用于筛选。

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

[[users]]
name = "oncall"
role = "operator"
token_env = "SW_OPERATOR_TOKEN"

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

未配置用户时禁止所有管理动作。管理员和操作员需要 audit_path。目标必须显式配置 managed 和 token_env。管理节点名及升级版本不能以连字符开头。请在首次操作前准备好可写审计目录。systemd 示例通过 StateDirectory 提供 /var/lib/monitor-server。按实际容量安排外部归档。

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

## 事件与历史存储

事件与历史查询均可传 `?limit=N`，只取最新 N 条，按旧到新返回。超出各自范围返回 400。数据库查询同时提供 before_id 时先排除该 ID 及更新的记录，再截取最新 N 条。

`GET /v1/events` 按时间顺序返回最近 1024 条连接状态、严重检查数和 Fatal 数变化，供看板显示。计数相同的不同故障需要查看 Agent 明细。事件保存在内存，告警通知及重试继续由 Agent 负责。

`GET /v1/nodes/{name}/history` 默认返回最近 720 个成功样本。看板绘制 CPU 和严重检查数，显示可用采样点，不对离线时段补零。

需要跨重启历史时，使用含 postgres 功能的 Server。没有数据库时省略 postgres_env 即可。Agent 不依赖数据库客户端。

```bash
cargo build --release -p monitor-agent --bin monitor-server --no-default-features --features postgres
```

在 Server 顶层增加 `postgres_env = "SW_DATABASE"`。该变量使用 PostgreSQL 连接字符串，例如 `host=127.0.0.1 port=5432 user=service_watch dbname=service_watch`。仅允许单个回环 IP，连接不使用 TLS，需要远端存储时通过本机受保护的代理连接。请使用专用数据库和账户。首次使用创建 service_watch_samples 表及索引，需相应权限。

启用后接口读取数据库，按 archive_id 升序返回最近 720 个样本。使用最早一条的 archive_id 作为 `?before_id=1234` 可向前翻页。历史以节点名区分，不要将旧节点名分配给其他机器。保留期由数据库管理员按 recorded_at 管理。归档使用独立的 1024 项有界队列，故障或过载可能丢样本；历史查询不可用时返回 503，实时看板和本机恢复继续工作。审计、用户、事件和节点清单不在此表中。

## 故障排查

先确定错误来自哪个端点。Server 返回的 HTTP 状态表示本次 API 调用的结果，节点清单中的 error 表示最近一次采集的结果，批量响应中的值表示每个节点的处理结果。

| 现象 | 建议检查顺序 |
| --- | --- |
| 看板能打开，清单为空 | 确认启动时传入了 Server 配置。清除分组筛选。上报节点要等首次有效心跳才出现在列表中 |
| 数据 API 返回 401 | 核对 Server 的用户令牌。该令牌与 Agent 的控制令牌分别配置 |
| 拉取显示 unauthorized 或 unsupported | 前者检查 token_env 与 Agent token 是否一致。后者在 Agent 上核对是否提供 GET /v1/overview |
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
