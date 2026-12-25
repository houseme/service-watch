# service-watch 项目路线图

**F40–F50 的首轮实现已分模块提交到本地分支，稳定版仍待跨平台和长跑验收。** 已修复多次轮转丢失恢复状态、进程后缀误绑定两类问题。升级前使用 `monitor-agent --check-config FILE` 检查恢复目标。旧版不声明状态格式时，首次升级采用手动迁移。详见[操作、恢复与交接](docs/OPERATIONS.md)。

| 顺序 | 目标 | 交付判断 |
| --- | --- | --- |
| [M0 · 稳定版准入](#m0) · P0 | F40–F42，持久保存恢复状态，消除目标歧义，验证候选包 | 多次轮转后冷启动决策一致，配置顺序不改变恢复对象，安装与回退有记录 |
| [M1 · 单机运维](#m1) · P1 | F43–F45，让值班人员确认操作、探测与通知结果 | 能解释一次故障为何触发或跳过重启、通知是否送达、服务是否恢复 |
| [M2 · 多节点运维](#m2) · P1 | F46–F48，量化轮询、归档和批量操作的可靠性 | 慢节点和数据库故障可定位，跨组操作被拒绝，未知结果可复核 |
| [M3 · 长期运行与交付](#m3) · P2 | F49–F50，按试点需求验证长期留存、迁移和交接 | 在独立环境完成一次备份还原、用量复核和退出演练 |

**核对日期为 2026-12-25。** 版本与实现以当日本地仓库为准。M0–M3 是建议的先后顺序，F40 起是本轮功能编号。仅 M0 建议作为下一稳定版的发布条件，后续阶段按验收结果排期。

## 1. 本次规划依据

| 范围 | 已核对的事实 |
| --- | --- |
| 候选版 | [工作区清单](Cargo.toml)仍为 `0.4.0-rc.1`。本地标签 `v0.4.0-rc.1` 指向 `1232f17b1416`，已包含独立 Server、桌面查看器、升级器和可选 PostgreSQL。按[候选版说明](docs/releases/0.4.0-rc.1.md)手动安装 |
| 标签后的提交 | 本地 `main` 的 `b129143af94a` 比该标签多 16 个提交。新增或改进了恢复诊断、分组权限与报告、采集时效、并发轮询、进程内存取证和 Windows 操作脚本。评估升级时须按提交区分构建 |
| 首轮实现 | `9782e93` 至 `c16e4ba` 已包含四节点 Docker 演示、恢复与升级保护、告警指标、命令回执、显式绑定、Fleet 诊断、归档工具、审计核对、节点详情页和共享趋势图。这些变更不在旧候选标签中 |

历史 F1–F39 的功能规格、R1–R8 评审和[已知偏差记录](docs/ROADMAP-2026-11-18.md#已知偏差记录-实现与原设计的差异)保留在[历史路线图](docs/ROADMAP-2026-11-18.md)。其中的版本段是早期规划编号。实际变更查 [CHANGELOG](CHANGELOG.md)，工程约束、单机和多节点实现规约分别见 [AGENT.md](AGENT.md)、[DESIGN.md](DESIGN.md) 和 [Fleet 设计](docs/FLEET-DESIGN.md)。

### 本轮交付进度

| 编号 | 已实现 | 待核实或推广 |
| --- | --- | --- |
| [F40](#f40) | 状态检查点、校验、崩溃恢复、旧格式提示和窗口裁剪 | 真实断电与慢盘长跑 |
| [F41](#f41) / F44 | 显式目标、后缀歧义拒绝、重载保护、HTTP/TCP 自愿启用恢复 | 部署现场逐项核对旧配置 |
| F42 | 新旧程序状态格式与配置双向预检、打包文档、长跑缺样判定 | 不同平台安装、完整升级回退与长跑 |
| F43 / F48 | [命令回执](crates/monitor-core/src/model/operation.rs)、CLI 限时等待、[批次审计与复核](crates/monitor-core/src/server/operations.rs)、Web 操作核对 | 审计截断、旧 Agent 无编号或 Server 中断时按未知处理 |
| F45 | 告警积压、最久等待、过期、丢弃和写盘异常指标与本机视图 | 真实接收方的送达核对 |
| F46 / F47 | 轮询耗时、离线通知、[归档指标](crates/monitor-core/src/server/postgres.rs)、历史断点、管理员诊断 | 生产网络容量和持续数据库故障演练 |
| F49 / F50 | 稳定节点标识、归属生效时间、按组清理、[离线备份还原](crates/monitor-core/src/server/postgres/maintenance.rs)与用量复核 | 试点数据核对、凭据撤销及实际销毁由环境负责人验收 |

## 2. 系统如何工作

工作区有三个 crate、五个可执行程序。[monitor-core](crates/monitor-core/src/lib.rs) 承担核心逻辑。[monitor-agent](crates/monitor-agent/Cargo.toml) 提供 Agent 入口和按功能启用的 `monitor-server`、`monitor-desktop`、`monitor-updater`。[monitorctl](crates/monitorctl/src/main.rs) 是独立的 Agent 命令行客户端。

```mermaid
flowchart LR
    subgraph A["单机 Agent"]
        C["采集线程"] -->|快照| E["eval 单写者"]
        E -->|告警事件| N["通知与失败重投"]
        E -->|恢复决策| R["进程管理 / SCM"]
        E -->|记录| J["本机 journal"]
        J -->|冷启动重放| E
        E -->|状态与指标| H["Agent 控制面"]
        H -->|命令入队| E
        E -->|指标报告| P["周期推送"]
    end
    L["monitorctl / 本机状态页"] --> H
    S["Fleet Server"] -->|拉取概览 / 授权操作| H
    P -->|签名心跳| S
    V["Web / 桌面查看器"] --> S
    S -->|可选归档| D[("PostgreSQL")]
    S -->|授权升级| U["独立 Updater"]
    U -->|升级后核对版本与就绪| H
```

单机可以从[仅采集配置](config/agent.observe.toml)开始，再按服务逐个启用监管。Server 可在没有本机 Agent、数据库或升级器时独立运行。Server 离线时，Agent 继续执行本地探测、通知和恢复。

### 2.1 单机采集、告警与恢复

| 模块与入口 | 当前能力 | 设计边界 |
| --- | --- | --- |
| [配置](crates/monitor-core/src/config.rs) · [运行时](crates/monitor-core/src/runtime.rs) · [热重载](crates/monitor-core/src/eval/reload.rs) | TOML 校验、启动预检、调度和停机。Unix 可发 SIGHUP，各平台可调用重载接口 | 热应用范围为 check、service、watch。重定义服务需等旧实例退出，其他配置段重启生效 |
| [采集](crates/monitor-core/src/collect/sysinfo_collector.rs) · [硬件扩展](crates/monitor-core/src/collect/deep/mod.rs) · [模型](crates/monitor-core/src/model/snapshot.rs) | CPU、内存、交换区、磁盘、网络、温度及关注进程。可选 Linux hwmon、macOS AppleSMC | 缺测保留原因。采样年龄超过 `max(2 × 采集间隔, 1 秒)` 标为过期。Windows 深度传感器显式降级 |
| [探测](crates/monitor-core/src/eval/check.rs) · [判定](crates/monitor-core/src/eval/mod.rs#L1242) · [事件](crates/monitor-core/src/eval/incident.rs) | HTTP、TCP、进程阈值，连续失败与成功判定、去重、升级、重通知和抖动抑制 | 观测不可用时跳过判定。检查告警与服务恢复有不同触发条件，绑定规则见 F41 |
| [告警投递](crates/monitor-core/src/alert/mod.rs) · [失败队列](crates/monitor-core/src/alert/spool.rs) | JSON、Slack、飞书、签名与分路投递，支持静默和维护窗口。解除与 Fatal 合成通知可穿透抑制 | 内存队列最多 256 条，满时丢最旧。失败落盘后按批重投，可能重复，超过 7 天过期。强制退出仍有内存丢失窗口 |
| [恢复策略](crates/monitor-core/src/recover/mod.rs) · [进程管理](crates/monitor-core/src/recover/process/mod.rs) · [孤儿对账](crates/monitor-core/src/recover/reconcile.rs) | 退出检测、启动宽限、连续确认、激活钩子、退避、滑动预算、Fatal 锁定、依赖启动与级联停止 | attach 只观察。进程操作核对 PID 与启动时间。Windows 服务目标按 SCM 状态确认。Agent 退出默认保留受监管子进程 |
| [恢复日志](crates/monitor-core/src/recover/journal.rs) · [指标历史](crates/monitor-core/src/metrics_history.rs) | journal 记录启动意图、结果、身份、预算与事件。关键写入等待同步确认，失败停止当前恢复实例 | 两类文件独立轮转。指标 JSONL 用于离线分析，不回填历史接口。多次轮转后的恢复规则见 F40 |
| [进程内存](crates/monitor-core/src/eval/memory.rs) · [Windows 脚本](docs/deploy/windows/private-memory-guard.ps1) | 按实例分别统计 RSS 峰值、最近 12 个样本和高位证据。Windows 可独立检查 Private Bytes | RSS 取证和 Private Bytes 告警均不直接驱动恢复。转储及定时回收由面向指定目标的外部任务执行 |
| [控制面](crates/monitor-core/src/control/mod.rs#L411) · [本机页面](crates/monitor-core/src/control/status_page.html) | 状态、日志、生效配置、Prometheus、可选 Bearer、TLS 与 mTLS。历史环上限 7,200 条，单次返回最多 600 点 | `/health` 表示进程可响应，`/ready` 表示 Agent 就绪。业务恢复仍需看目标状态和探测结果。HTTP 202 仅确认命令入队 |

### 2.2 多节点、归档与发布

| 模块与入口 | 当前能力 | 设计边界 |
| --- | --- | --- |
| [节点接入](crates/monitor-core/src/server.rs#L296) | 拉取 `/v1/overview` 或接收签名心跳。最多配置 256 个节点，默认最多 32 个并发拉取 | 推送节点仅提供摘要，不能下发管理命令。连接状态、样本时效、Agent 就绪和业务健康分别判断 |
| [Web](crates/monitor-core/src/fleet.js) · [桌面](crates/monitor-core/src/server/desktop.rs) · [报告](crates/monitor-core/src/server/report.rs) | 查询节点、分组、IP、资源趋势与异常。Server 保留全局最近 1,024 条事件、每节点 720 条摘要 | 桌面端只读并连接本机 Server。运营报告按本次 Server 运行期累计。事件是观测到的变化，不能还原全部原始告警 |
| [批量操作](crates/monitor-core/src/server/operations.rs#L447) | viewer、operator、admin 和分组授权。每批最多 32 个节点，整批预检，先写审计意图再逐节点派发 | 配置发布引用 Agent 已有文件。普通操作返回入队结果。升级逐节点核对版本与就绪，未确认即停止后续升级 |
| [PostgreSQL](crates/monitor-core/src/server/postgres.rs) | 可选回环数据库，1,024 个读写任务共享队列，相邻写入最多合并 64 条。支持分页与按 UTC 月统计观测节点日 | 拥塞或故障可丢样，数据库模式的历史读取失败返回 503。用量只供复核，实时状态独立于归档 |
| [升级器](crates/monitor-core/src/updater/mod.rs) · [制品](crates/monitor-core/src/updater/package.rs) · [发布流程](.github/workflows/release.yml) | GitHub、HTTPS 清单或固定地址，核验摘要、版本和配置，支持未完成事务恢复。三系统各覆盖 x86_64、ARM64 两个打包目标 | 内置升级器只替换 Agent，目标限正式版。回滚恢复程序文件，配置和数据兼容性需另行验证 |

<a id="m0"></a>

## 3. M0 稳定版准入

F40 和 F41 已固化回归测试。下文保留修复前的复现记录，F42 发布验收需针对同一个候选提交执行。未达到条件时继续手动试用，暂缓进入稳定升级通道。

<a id="f40"></a>

### F40 多次日志轮转后仍能恢复关键状态

**修复前。** 旧版只保留上一代，新文件从一条审计记录开始。重放只读取上一代和当前文件。[冷启动](crates/monitor-core/src/eval/mod.rs#L644)依赖重放结果判断是否跳过启动。若服务长期没有新事件，其他目标的日志也可能挤掉它最后一条有效记录。此时重启 Agent 存在误拉起或重复启动的风险。

**本次复现。** 在隔离副本中调用 `run_tracked_writer_with_limit`，将默认 10 MiB 的轮转阈值调至 4 KiB。分别为四个目标写入 Fatal、未决 `SpawnIntent`、已确认进程身份和一次自动重启。随后分两轮追加审计，每轮 14 条，每条消息带 256 个填充字符。每轮关闭写入端、等待写入任务退出后调用 `replay_checked`。期间没有复位、退出或启动结果事件。

| 重放时点 | Fatal 锁定 | 未决启动意图 | 进程身份 | 重启记录 |
| --- | --- | --- | --- | --- |
| 第一次轮转后 | 保留 | 保留 | 保留 | 保留 |
| 第二次轮转后 | 缺失 | 缺失 | 缺失 | 缺失 |

测试验证了重放结果，未执行真实业务进程的重复启动。已有[单次轮转测试](crates/monitor-core/src/recover/journal.rs#L2133)可以继续作为对照。

**当前实现。** [单写者](crates/monitor-core/src/recover/journal.rs#L711)将旧代有效状态压缩为可重放的 JSONL 前缀，与本代日志合并，先同步再原子替换。检查点记录字节长度和校验值，[重放](crates/monitor-core/src/recover/journal.rs#L767)遇到检查点会重建状态，避免中途退出后重复计入预算。校验失败时拒绝启动。多轮回归覆盖了五轮追加、复位、身份释放、预算和意图，另有中断、损坏、告警与过期预算测试。

- [ ] 无轮转、连续轮转 3 次及以上、轮转各步骤中断后，使用同一事件序列得到相同的冷启动决定。存活旧实例和未决启动均不得产生第二次启动。
- [ ] 复位、退出、启动结果及预算过期在重放后仍然生效。新老日志交错时不重复计算预算，已解除的告警不复活。
- [ ] 覆盖旧格式迁移、损坏快照、不可写目录、慢盘和回退。无法从旧日志推断的历史缺口要显式提示，不能靠生成空快照补齐。

<a id="f41"></a>

### F41 让检查结果指向唯一目标

**修复前。** 旧版示例声称按检查名称绑定服务，调度器实际只给普通进程检查绑定服务。名称和采样对象查找采用首个后缀命中项。

在隔离副本中依次声明 `edge-api`、`api` 两个服务，通过配置校验后构造调度器，再次调用 `rebind`。两次观察相同。

| 输入 | 修复前 | 当前行为 |
| --- | --- | --- |
| HTTP 检查名为 `edge-api` | 无服务绑定 | 保持独立告警，修正示例，避免升级后突然触发重启 |
| TCP 检查名为 `api` | 无服务绑定 | 同上 |
| CPU 检查名为 `cpu`，`process = "api"` | 绑定到先出现的 `edge-api` | 拒绝歧义并列出候选项。用 `service:api` 明确选择 |

**当前实现。** [目标解析](crates/monitor-core/src/config.rs#L702)由配置校验、[绑定](crates/monitor-core/src/eval/mod.rs#L3313)和[采样查找](crates/monitor-core/src/eval/mod.rs#L3444)共用。旧配置只有唯一后缀时兼容并在检查预览中列出完整目标。多个候选拒绝加载，使用 `service:完整名称` 或 `watch:完整名称`。HTTP/TCP 用 `recover_service` 显式启用恢复。

- [x] 对服务顺序做排列测试。相同配置含义必须得到相同目标或相同的歧义错误。`--check-config` 给出涉及的检查名、候选项和可用写法。
- [x] 绑定变化时丢弃旧探测结果，重新开始连续确认。非法热重载保留原拓扑。测试观察实际受影响的进程身份与预算，不能只断言解析成功。
- [x] 同步中英文示例、配置说明和 [DESIGN §8](DESIGN.md#8-恢复模型-supervise)。普通 HTTP/TCP、只读目标、RSS 取证、Private Bytes 告警均不可因同名新增恢复动作。

### F42 验证同一候选包的安装、升级与回退

| 验收场景 | 通过条件与交付物 |
| --- | --- |
| 干净检出与兼容 | 若纳入当前页面和 Docker 改动，将共享的 JS、CSS、Compose 和 TOML 一并纳入版本控制。在干净检出上构建并检查示例。新 Server 能读取旧 Agent，缺失字段显示未知。另列 Rust 公共结构体新增字段对调用方的迁移说明 |
| 升级与回退 | 候选版按手动安装路径验证。升级器使用隔离的正式版本号测试包演练启动失败、就绪失败和中途退出。核对回退后的版本、配置、journal 与 spool，以及存活的子进程。若旧程序无法安全读取新状态，在切换前阻止该组合升级并提供迁移步骤 |
| 三平台与六个打包目标 | 按[发布指南](docs/RELEASE.md)检查统一包、五种独立包及摘要。分别记录 Linux、macOS、Windows 的安装、启动、停机和回退证据。单列仅构建的架构。候选版不生成稳定版更新清单 |
| 性能与长跑 | 固定候选二进制、配置和合成负载，执行[快速检查](docs/deploy/perf-check.sh)与 [24 小时长跑](docs/deploy/soak-24h.sh)。沿用脚本预算，单核 CPU 均值低于 2%，第 120 次采样至结束 RSS 增量小于 20 MiB，`/ready` 失败为 0。缺样或跳过判定时补测 |

发布记录应附候选提交、平台、功能开关、测试结果和回退结论。保留 Rust 2024、Apache-2.0、工作区成员不声明 `rust-version`、核心逻辑与程序入口分离的约束。

<a id="m1"></a>

## 4. M1 单机运维

**目标场景**是值班人员收到告警后，仅凭本机状态、命令行与日志就能判断故障、处理动作和恢复结果。操作回执及命令示例见[操作手册](docs/OPERATIONS.md)。

| 功能 | 实现范围 | 验收条件 |
| --- | --- | --- |
| F43 · 操作结果查询 | 延续 HTTP 202，新增可选操作编号。由 eval 记录接受、拒绝、完成或结果未知，关联检查、复位、重启和重载。CLI 可限时等待，旧客户端仍可只看状态码 | 对未知目标、Fatal、队列满、无效配置和 Agent 中断分别测试。重启完成有新实例或 SCM 状态证据，另列业务探测结果。超时不报告成功，不自动重发 |
| F44 · 显式健康恢复 | 依赖 F41。为 HTTP/TCP 增加可选的受监管服务引用，默认仅告警。沿用现有宽限期、连续确认、依赖、退避与预算，提供只读预览，列出可能被重启的服务 | 同一故障分别运行未绑定和显式绑定配置。前者重启次数为零，后者达到确认条件才执行。覆盖短暂超时、多个检查结论冲突、切换配置、依赖中断和预算耗尽 |
| F45 · 告警积压与诊断 | 在现有指标与本机页面显示待投递数、最旧事件年龄、过期数和写盘失败。按事件标识串联告警、重试与解除，明确提供方接收和人员确认的区别 | 断开测试接收端，制造队列溢出再恢复。对照接收端、磁盘和计数器核算成功、重复、丢弃与过期。通知故障不阻塞恢复调度，解除与 Fatal 通知仍穿透静默 |

**平台验证并行开展。** 沿用[历史硬件待办](docs/ROADMAP-2026-11-18.md#后续验收与扩展)，补充 Linux hwmon、Intel Mac 和 Apple Silicon 设备的读数、单位及缺测原因。Windows 分开验证 Agent 自身作为服务、监管另一个 SCM 服务、Job 子进程清理和[内存保护任务](docs/deploy/windows/README.md)。在隔离环境核对同一实例转储去重、磁盘余量不足时跳过转储、计划回收一天最多一次，以及 PID 复用时拒绝动作。

<a id="m2"></a>

## 5. M2 多节点运维

**优先验证慢节点对健康节点的影响。** 现有[拉取任务](crates/monitor-core/src/server.rs#L476)共享并发许可。按默认周期 10 秒、请求超时 5 秒估算，256 个节点同时到期且全部超时时，32 个并发名额需要 8 批，单轮约 40 秒。这个估算只用于选择压测场景，256 是配置上限，实际支持规模需实测。

| 功能 | 实现范围 | 验收条件 |
| --- | --- | --- |
| F46 · 轮询容量与离线诊断 | 分别记录排队耗时、请求耗时、距上次成功的时间和 Agent 样本年龄。先量化积压，再决定是否需要错峰或慢节点退避。可选离线通知只由 Server 产生，避免与 Agent 业务告警重复 | 用 32、128、256 节点分别模拟 0%、10%、50% 超时。记录健康节点刷新间隔的 P95/P99、内存和请求并发峰值。建议先以 10% 超时时健康节点 P95 不超过两个轮询周期为试点目标。列出达标规模，验证推送超时检测独立运行 |
| F47 · 归档质量与历史查询 | 暴露队列深度、入队丢弃、写入失败或结果未知、最近成功归档时间。历史页标记缺口并区分无数据、过期与查询失败 | 在临时 PostgreSQL 中验证断连、队列满、恢复写入和游标翻页。实时节点查询仍可用，历史失败明确返回 503。时间线不跨缺口连线，受限账号不能看到旧分组记录 |
| F48 · 批量操作核对 | 依赖 F43。将批次编号、节点操作编号、操作人和前后状态关联到现有审计。保留先审计后派发、整批授权与串行升级。旧 Agent 只展示已知结果 | 混合越权批次派发数为零。意图审计失败时不执行。结果写入失败、客户端断开、Server 重启后能列出待核对节点，不自动重复重启。升级未确认时后续节点标为未尝试 |

**看板验收随功能交付。** 用当前 Docker 四节点演示核对节点详情直达、返回列表、筛选和趋势联动。另配一组受限账号、签名推送节点及过期样本，逐项比较 API、Web 和桌面共有字段。离线保留最后成功时间，缺测处断开曲线，推送节点明确标注仅有摘要。容器共享网络命名空间，跨主机网络故障需单独演练。

<a id="m3"></a>

## 6. M3 长期运行与交付

进入条件为至少一个[试点](docs/PILOT.md)完成接入、故障告警、授权恢复、分组隔离和回退演练，并明确提出跨月留存、换机或交接需求。先按同一管理域内的私有部署验证。

- [ ] **F49 · 节点身份与数据生命周期。** 默认按组名和节点名归档。配置 node_id 和 effective_from 后按稳定标识和归属时间隔离历史，保留旧记录来源。用同名换机、迁组和跨月数据验证历史不会串到新主机，旧记录不会被错误授权。为 journal、告警队列、审计、转储和归档分别约定保留与清理规则。
- [ ] **F50 · 备份还原与试点交接。** 在空环境从备份恢复配置、审计和归档，记录实际恢复耗时和数据缺口。按 UTC 节点日与试点清单核对，单列丢样、迁移和不确定日期。完成凭据撤销、数据导出和删除验证，保留验收记录。

**暂缓范围。** 默认部署继续支持无数据库运行。分组只用于同一管理域内授权，独立客户分别部署。共享多租户、跨 Server 自动接管、自动结算和零停机承诺均不纳入本轮规划。若后续需要这些能力，先独立评估隔离、故障恢复和审计要求。

### 当前边界和后续改进

| 问题 | 本轮已有处理 | 仍需进一步验证或设计 |
| --- | --- | --- |
| 响应丢失后能否重复发起操作 | 客户端超时不重发，原 ID 可查询，审计缺行保留未知 | Agent 重启后回执不保留。若需要跨重启自动重试，需先实现持久幂等键、去重期限和过期处理 |
| 离线告警是否可靠到达 | Server 独立观察连接边沿，用有界队列发送 | 持续离线不会重复提醒，Server 停机时依赖外部探活。需要强投递保证时再增加可靠通知存储 |
| 是否能把归档当成账本 | 有界归档、显式丢样和未确认计数、稳定身份与节点日核对 | 归档保留运维属性。旧记录切换身份时需人工核对，断档不能直接推算账单 |
| 升级后能否恢复全部数据 | 本地 Agent 升级做状态格式与配置预检，Server 支持独立归档备份还原 | 两者不共享事务。恢复前独立保存各 Agent 数据目录与外部凭据，跨系统还原需分别演练 |
| 大规模运行是否适合默认参数 | 运行时观测排队、请求和刷新耗时，有短时容量矩阵 | 真实网络、慢磁盘、长期内存增长、事件高峰及高延迟客户端需用生产相近的负载复测 |

## 7. 2026-12-25 验证记录

本地 macOS ARM64，使用当前工作区源码，包含原有看板和 Docker 改动。验证数据与候选标签、线上部署分开记录。

- 默认功能的工作区测试 404 项通过。启用深度采集、桌面、PostgreSQL 和升级器后，443 项通过，4 项默认忽略。真实 PostgreSQL 的 2 项测试和 1 项容量矩阵已单独执行。JSONL 编码微基准也已单独通过，首尾基线波动明显，不能据此判断性能收益。
- 临时 PostgreSQL 的重连、分页、跨组隔离、旧数据、UTC 月报、备份还原与分组清理通过。5 行样本备份 44 ms、恢复 59 ms，重复导入非空库被拒绝。这组数据只用于核对流程。
- 60 秒 release 合成负载的单核 CPU 均值 0.13%，RSS 增长 5,040 KiB。短时结果不能替代 24 小时长跑。
- 本机另按独立组件构建五个 release 程序。macOS ARM64 统一包和五个独立包解包与摘要校验通过，桌面应用通过本地临时签名验证。用解包后的 Agent、Server 和 CLI 实测检查、拒绝未知重启、重载、批次核对与无数据库备份恢复。Chrome 验证了登录、节点详情、趋势、批次回执及 Agent 积压指标。
- 使用 `cargo portable` 构建 Linux ARM64 musl 调试程序并只读挂载到独立 Compose 演示，4 个节点均在线，历史查询与告警指标通过。此结果不代表 Linux GNU 正式包。Windows x86_64 GNU 的无默认功能 SCM 和采集编译检查通过，内存保护脚本的模拟测试通过。MSVC SDK 缺失，未构建该发布目标。
- 远端 CI、Windows SCM 与 Job、真实跨系统升级回退、Linux hwmon 和不同机型传感器、24 小时长跑、客户环境的权限撤销及销毁尚未验证。

### 拉取容量实测

使用回环测试端点，轮询间隔 2 秒、请求超时 1 秒、并发限制 32，每种组合观测 13 秒。健康节点按相邻成功接收的间隔计算。下表单位为毫秒，每格依次列出 P95 和 P99。超时节点数取最接近的整数。

| 节点数 | 无超时 | 约 10% 超时 | 50% 超时 |
| --- | --- | --- | --- |
| 32 | 2001 / 2001 | 2001 / 2001 | 2001 / 2006 |
| 128 | 2003 / 2005 | 2005 / 2007 | 3001 / 3003 |
| 256 | 2023 / 2031 | 2019 / 2030 | 4010 / 4011 |

约 10% 超时的三档都满足 P95 不超过两个周期的试点目标。256 节点半数超时时 P95 达到 4010 ms。最高采样并发 32，测试进程 RSS 采样峰值约 32.1 MiB，包含模拟端点与测试客户端。短请求可能落在采样点之间。跨主机吞吐、稳定容量需在目标环境按实际间隔复测。

### 复核入口

```sh
export RUSTUP_TOOLCHAIN=stable
cargo fmt --all --check
features=collect-deep-hardware,monitor-agent/desktop,monitor-agent/postgres,monitor-agent/updater
cargo clippy --locked --workspace --all-targets --features "$features" -- -D warnings
cargo test --locked --workspace --features "$features"
cargo test --locked -p monitor-core --lib --features collect-deep-hardware,postgres,updater fleet_capacity_matrix -- --ignored --nocapture
```

真实数据库测试使用三个隔离的临时库。按 [CI 配置](.github/workflows/ci.yml) 设置 `SW_TEST_PG`、`SW_BACKUP_PG` 和 `SW_RESTORE_PG` 后运行 `cargo test --locked -p monitor-core --features postgres --lib server::postgres:: -- --ignored`。不要指向业务库。平台验收另查 [Windows SCM 演练](.github/workflows/windows-scm.yml)和[发布指南](docs/RELEASE.md)。
