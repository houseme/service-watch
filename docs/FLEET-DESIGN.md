# 统一运维平台架构设计

本文描述当前工作区的 Agent、Server 和可选 PostgreSQL 实现，覆盖 P1、P2 已落地的部分。部署和操作示例见[使用指南](FLEET.md)，单机监控和恢复状态机见 [Agent 设计](../DESIGN.md)。

## 传输边界

Agent、Server、Updater 共用 TLS 与强制客户端认证监听实现。Server 的每个节点和升级器端点将地址与客户端绑定，只有使用默认系统信任且不携带客户端身份的连接才共享默认客户端。概览、动作、回执和升级验证均使用相应端点。配置私有 CA 的连接仅信任指定根。客户端身份不会随重定向发送。

数据库连接由一个配置对象统一创建。未配置 TLS 时仅接受单个回环 IP。启用 `postgres_tls` 后采用强制 TLS 模式，校验服务器名称和指定 CA，可额外使用客户端证书。详见 [TLS 与 mTLS 指南](TLS.md)。

## 1. 部署单元与职责

**Agent 独立执行监控和恢复，Server 汇总跨节点信息并协调授权操作。** 两者可以分别构建和启动，无需共享文件系统或共同的启动顺序。Server 可以在空清单下运行。Server 不可达时，Agent 仍在本机评估检查、发出告警、执行恢复和记录日志。

```mermaid
flowchart LR
    subgraph Host["业务主机"]
        Collect["采集线程"] --> Eval["Agent 调度器"]
        Eval --> Local["本地告警与进程恢复"]
        Eval --> Journal["journal 与告警 spool"]
        Eval --> Control["Agent 控制面 9170"]
        Collect --> Control
        Eval --> Push["可选指标推送"]
    end
    subgraph Center["管理机"]
        API["Server API 9180"] --> Cache["节点快照、事件、历史"]
        Poll["每节点轮询任务"] --> Cache
        API --> Ops["鉴权与批量操作"]
        Ops --> Audit["操作审计 JSONL"]
        Ops --> Adapter["外部升级程序"]
        Cache --> Queue["可选归档队列"]
    end
    Poll -->|GET /v1/overview| Control
    Push -->|签名心跳| API
    Ops -->|已授权管理请求| Control
    Browser["看板或 API 客户端"] --> API
    Queue --> PG[("PostgreSQL")]
    Prom["Prometheus"] -->|抓取指标| Control
```

图中展示两种接入方向。同一节点条目选择拉取或推送一种方式。图中的端口是默认值，Server 默认绑定回环地址。容器内显式开启 allow_non_loopback 且配置认证用户时可绑定容器网卡，详见 [Docker 部署](DOCKER.md)。远程访问由外部代理或隧道接入。

| 模块 | 负责的工作 | 代码入口 |
| --- | --- | --- |
| Agent 运行时 | 启动采集、调度、告警和控制面，管理停机 | [runtime.rs](../crates/monitor-core/src/runtime.rs) |
| Agent 控制面 | 组合最新快照，导出指标，将控制命令送入本机队列 | [control/mod.rs](../crates/monitor-core/src/control/mod.rs)、[共享模型](../crates/monitor-core/src/model/control.rs) |
| Agent 推送 | 按周期发送签名的 MetricsReport | [metrics_push.rs](../crates/monitor-core/src/alert/metrics_push.rs) |
| Server 入口 | 读取独立 TOML，检查配置或启动监听 | [monitor-server.rs](../crates/monitor-agent/src/bin/monitor-server.rs) |
| Server 节点管理 | 组装清单、并发轮询、接收心跳、维护节点状态及事件 | [server.rs](../crates/monitor-core/src/server.rs) |
| 管理操作 | 角色校验、版本映射、批量执行、审计、升级复核 | [operations.rs](../crates/monitor-core/src/server/operations.rs) |
| 历史归档 | 连接数据库、写样本、按节点分页查询 | [postgres.rs](../crates/monitor-core/src/server/postgres.rs) |
| Web 看板 | 读取摘要、分组筛选、显示事件与历史趋势 | [fleet.html](../crates/monitor-core/src/fleet.html) |

两个二进制同属 Cargo 包 `monitor-agent`。Server 入口不启动 Agent 运行时。`server` 功能提供内存模式，`postgres` 包含 `server` 并增加归档支持，运行时配置 `postgres_env` 后才使用数据库。构建特性见 [Agent 清单](../crates/monitor-agent/Cargo.toml) 和 [Core 清单](../crates/monitor-core/Cargo.toml)。

## 2. 节点身份与数据流

Server 启动时合并 TOML 静态清单和可选环境变量授权名单。节点名全局唯一，用作 API 路径和操作目标。分组同时用于可选的账号授权和历史归档。命名组的归档键为 `组名/节点名`，斜线不能出现在组名或节点名中。旧键仅全清单账号可查。更换主机时复用名称会把两台机器的历史放在一起。

| 行为 | 拉取节点 | 推送节点 |
| --- | --- | --- |
| 连接发起方 | Server 读取 Agent 的 `/v1/overview` | Agent 向 Server 的 `/v1/heartbeat/{name}` 提交指标 |
| 身份来源 | 静态地址和 Agent 控制令牌 | 预先配置的节点名及独立签名密钥 |
| 首次出现 | 启动后可见，首次请求完成前为 pending | 首次有效心跳后出现在节点列表 |
| 可用数据 | 状态、目标、运行指标、硬件和被监控进程 | 运行指标，硬件、版本及目标详情可能为空 |
| 离线条件 | 单次轮询失败 | 超时检查发现距上次接收已满三个周期 |
| 管理能力 | 仅显式授权后可管理 | 仅接收上报 |

每节点一个异步任务。拉取任务等待本轮完成后才发起下一轮，跳过错过的周期。Agent 从各自的 watch 通道获取最近报告，查询不会触发一次新的全机扫描。各通道采样时刻可能不同。

心跳按原始请求体验签，使用 Agent 的 `last_collect_at` 检查时钟偏差和采样顺序。Server 用单调时钟判断接收超时，用墙钟记录 `last_success`。后者表示 Server 最近成功接收数据的时间。排查采集停滞时还应查看 `overview.sampled_at` 或 `pushed.last_collect_at`。Server 重启会清除心跳时间水位。

Server 通过共享信号量限制拉取并发数，达到上限后排队。心跳接收和超时检测独立运行。采集过期与网络断开分别记录，旧 Agent 无采集时效时保持兼容。成功接收后更新节点最新值并追加摘要样本。失败时保留原值和原成功时间，另记错误。调用方先判断连接状态，再判断 Agent 是否就绪以及业务是否健康。Server 自身的 `/health` 不依赖任一节点或数据库。

## 3. 状态与持久化

| 数据 | 存放位置 | 生命周期与故障行为 |
| --- | --- | --- |
| 本机恢复记录、待投递告警 | Agent 数据目录 | 按本机 journal 和 spool 规则重放，不依赖 Server |
| 最新报告、心跳时间水位 | Server 每节点内存 | 重启后重新采集，数据库不回填在线状态 |
| 连接、就绪、采集和告警状态变化，意外退出及启动失败增量 | Server 全局事件队列 | 保留最近 1024 条。计数相同的目标替换可能不产生事件 |
| 成功采样摘要 | Server 每节点内存 | 每节点最多 720 条，含接收时间、采集时效、资源及服务摘要、严重检查数和 Fatal 数 |
| 可选历史 | PostgreSQL 的 service_watch_samples | 按节点和递增 ID 查询，保留期由运维管理 |
| 批次意图和执行结果 | Server 本地 audit_path | 追加 JSONL，按记录同步落盘，需外部归档 |

数据库读写共用容量为 1024 的队列和一个工作任务。采样路径尝试入队，不等待数据库。归档失败可丢样本，失效连接在后续任务中重建。启用数据库时，历史接口直接查询数据库，失败返回 503，实时状态仍从内存获取。数据库保存摘要，无法重建完整硬件快照、审计或告警事件。

## 4. 权限、执行与故障边界

用户访问 Server 的 Bearer 令牌、Server 调用 Agent 的控制令牌、Agent 上报的签名密钥分别配置。未配置用户时保留本机只读访问。配置用户后，数据 API 校验角色，页面框架和健康接口仍公开，心跳独立验签。用户权限覆盖可选的 groups 列表，省略时覆盖整个清单。事件先按授权范围筛选，再截取最新记录。管理批次先校验全部节点再执行。

```mermaid
sequenceDiagram
    participant C as 运维客户端
    participant S as Server
    participant L as 审计文件
    participant A as Agent
    C->>S: POST /v1/actions
    S->>S: 校验角色、全部节点、动作及参数，申请批次锁
    S->>L: 写入批次意图并同步
    alt 意图写入失败
        S-->>C: 503，未发送动作
    else 意图写入成功
        loop 按清单顺序处理
            S->>A: 检查、重启、复位或加载指定配置
            A-->>S: 入队响应或错误
            S->>L: 写入该节点结果并同步
        end
        S-->>C: 按节点返回结果
    end
```

批次锁在单个 Server 进程内生效。客户端断开后已启动的执行任务可以继续，但没有跨 Server 重启的任务恢复。批处理不提供跨节点事务或自动撤销。结果审计失败可能发生在动作已发送之后，需先查 Agent 状态再决定是否重试。

- **配置发布**将版本名映射到每台 Agent 已存在的文件路径。Agent 自行读取、校验及热加载拓扑。配置文件配送、启动配置切换需另行完成。
- **滚动升级**先读取实时版本和就绪状态，按节点配置调用[内置升级器](UPDATER.md)或管理机预装的外部适配器。程序返回成功后再次直接读取 Agent，只有版本匹配且就绪才确认成功。任何未确认的节点都会阻止后续节点升级。内置升级器在节点本地验证制品、切换版本并处理失败回滚。外部适配器模式由部署程序承担这些职责。
- **集中告警**目前聚合状态变化。原始事件追踪和外部通知仍由 Agent 执行。监控 Server 自身或发现整个管理机失联需要独立探活。

[使用指南](FLEET.md)列出配置示例、接口、超时和故障排查方法。[单机运行手册](RUNBOOK.md)覆盖 Agent 本地恢复。

## 5. 查询与归档边界

运营报告在每次接收时累计计数，只在查询时按授权分组合并。每个节点单独加锁获取快照，不持锁等待 I/O，也不承诺全清单同一时点。报告不依赖有限的事件队列。按月用量核对使用独立的数据库连接和只读查询，按 PostgreSQL 归档的 UTC 日期与节点键去重。该命令仅供本地数据库操作员使用，不开放 Web API。

事件快照只在持锁时截取最新 N 条的共享引用，释放锁后编码 JSON。历史查询在内存环或 PostgreSQL 内执行数量限制。省略 limit 时保持原窗口上限。桌面端每轮最多请求 12 条事件和 48 个样本，默认完整窗口分别为 1024 和 720 条。

归档任务只合并已经排队的相邻写入，每批最多 64 条，不等待凑满。读请求是批次边界，排在该次读取后面的写入不会越过它。批量写入按入队顺序分配记录 ID。单次操作超时为 5 秒，失败后回收连接任务并等待 1 秒再处理后续请求。单次批次故障最多影响 64 个样本，超时可能发生在数据库已经提交之后，不自动重试。持续不可用仍可能丢失更多样本。
