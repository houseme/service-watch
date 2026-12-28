# service-watch Windows 部署 (SCM / sc.exe)

> 双击 [start-service.cmd](start-service.cmd) 启动已注册的服务，或在未安装时运行前台 Agent。详见[一键启动](../../DEPLOY-WINDOWS.md#解压后一键启动)。
> 注册开机自启服务请用 [install-service.ps1](install-service.ps1)(`#Requires -RunAsAdministrator`)。
> 总览/升级/卸载见 [../README.md](../README.md),日常处置见 [../../RUNBOOK.md](../../RUNBOOK.md)。

## 1. 构建 (先读:NASM + CMake)

TLS 栈为 rustls + **aws-lc-rs**(reqwest 0.13 起无 ring 备选)。默认 feature 组合
(含 `probe-http` / `notify-webhook` / `control-http`) 构建需要 **NASM 与 CMake**:

```powershell
# MSVC 工具链 + NASM/CMake
rustup default stable-x86_64-pc-windows-msvc
choco install nasm cmake        # 或手动安装并加入 PATH
nasm -v; cmake --version        # 两个都必须能在 PATH 中找到

# F15 SCM 形态(生产推荐):加 windows-service feature,--service-run 才生效
cargo build --release -p monitor-agent --features windows-service
cargo build --release -p monitorctl
# 产物:target\release\monitor-agent.exe / monitorctl.exe
```

**降级组合**(无 http，不需要 NASM/CMake;F15 形态同样可叠加
`--features windows-service`):

```powershell
cargo build --release -p monitor-agent -p monitorctl `
  --no-default-features --features collect-sysinfo,windows-service
```

代价 (务必知晓):失去 HTTP 探测、Webhook 告警与控制平面 —— `monitorctl` 无法
连接 agent(`/health /status` 等端点不存在),只剩硬件/进程采集与 TCP/process
检查。生产部署不建议降级;确要降级时，告警可改用外部轮询 `journal.jsonl` 的
旁路方案。

## 2. 目录布局与安装

脚本默认使用以下目录，服务注册通过结构化参数处理路径与凭据。

| 内容 | 路径 |
|---|---|
| 二进制 | `C:\service-watch\monitor-agent.exe`、`monitorctl.exe` |
| 配置 | `C:\service-watch\config.toml`(模板：`config\config.example.toml`) |
| data_dir(journal) | `C:\service-watch\data`(须与 config `[agent].data_dir` 一致) |

```powershell
# 0) 放置文件(以管理员 PowerShell 执行)
New-Item -ItemType Directory -Force -Path C:\service-watch | Out-Null
Copy-Item target\release\monitor-agent.exe C:\service-watch\
Copy-Item target\release\monitorctl.exe    C:\service-watch\
Copy-Item config\config.example.toml       C:\service-watch\config.toml
# notepad C:\service-watch\config.toml
#   [agent].data_dir = "C:\service-watch\data"
#   [[service]] command = "C:/apps/my-app/app.exe"   # TOML 中正斜杠免转义,或写 "C:\\apps\\..."

# 1) 自检
C:\service-watch\monitor-agent.exe --check-config C:\service-watch\config.toml

# 2) 安装为服务(脚本内置:已存在检查、路径校验、配置校验、失败恢复动作)
Set-ExecutionPolicy -Scope Process Bypass -Force
.\docs\deploy\windows\install-service.ps1
# 可选参数:-InstallDir / -ConfigPath / -DataDir / -ServiceName
#           -ServiceAccount .\svcwatch -ServiceAccountPassword <pwd>   # 专用账户
#           -NoStart                                                   # 只注册不启动
```

脚本行为摘要：

- `New-Service` 通过 `BinaryPathName` 注册 SCM 入口，专用账户使用 `PSCredential`，配置路径与日志路径带引号。
- `sc.exe failure` 失败恢复 (见 §3);
- 专用账户时用 `icacls` 授予 DataDir 完全控制 (需另具备"作为服务登录"权利);
- 防火墙**默认不建规则**——控制平面只听 `127.0.0.1:9170`,回环流量不经过防火墙
  入站过滤;将来 listen 改非回环时的参考命令见脚本注释 (远程暴露时应叠加 [control] token 与 TLS/mTLS,见 RUNBOOK §1.2d/§1.2e);
- 启动后轮询 `GET /ready` 至多 30s 并汇报。

### `C:\server` 七进程配置与飞书告警

飞书正文的“事件时间”取本次告警、升级、抖动或恢复事件的 `last_seen`，按北京时间显示到秒，例如 `2026-12-25 10:30:00 (UTC+08:00)`。重试和暂存重投保留原事件时间，签名时间按实际发送时刻重新计算。

[Windows 配置模板](../../../config/windows.server.example.toml) 为 `acc`、`center`、`dba`、`gs`、`gw`、`ls` 和 `sns` 分别设置了 EXE 绝对路径和工作目录。`gs` 与 `sns` 分别运行各自目录下的 `GameServerD.exe`。

将填好飞书 URL 和签名密钥的 `windows.server.local.toml` 放到 Windows 的 `C:\service-watch\config.toml`，并限制该文件的读取权限。保留构建默认 feature 以启用 `notify-webhook`。用以下命令校验配置格式，然后检查 EXE 文件、启动参数、依赖和服务账号。配置未声明依赖，各目标会独立拉起。接管时先停原启动器和现有实例，避免重复启动。

```powershell
C:\service-watch\monitor-agent.exe --check-config C:\service-watch\config.toml
```

校验通过且具备接管条件后，按上一节注册为 Windows 服务。该配置每 5 秒对 8 个本机监听端口做一次 TCP 探测，单次超时为 1 秒。端口异常和恢复通过飞书通知，进程退出由 agent 独立处理。

这 7 个进程均启用了 `immediate_restart`。agent 确认首次退出后，当轮尝试拉起，默认调度最长每 1 秒检查一次是否退出。连续崩溃或启动失败会退避重试，最长退避 10 秒，`max_restarts = 0` 允许持续尝试。新策略需要使用更新后的 `monitor-agent.exe`。目标若已锁定为 Fatal，先确认现场进程状态，再用 `monitorctl reset <target>` 解除闩锁。

配置 `webhook_secret` 时，每次投递按当前时间戳计算签名。飞书需返回 HTTP 2xx 且 JSON `code` 为 `0` 才确认成功。投递失败沿用重试与失败暂存机制。机器人若启用了关键词校验，请确保允许消息自带的 `service-watch` 关键词。[飞书自定义机器人指南](https://open.feishu.cn/document/client-docs/bot-v3/add-custom-bot?lang=zh-CN)

## 3. 失败恢复动作 (sc failure)

安装脚本已执行等价命令：

```powershell
sc.exe failure service-watch reset= 86400 actions= restart/5000/restart/5000/restart/5000
sc.exe qfailure service-watch          # 核对
```

- `actions= restart/5000/...`:第 1、2 及后续次失败都在 5 秒后重启 (三段槽位);
- `reset= 86400`:24 小时无失败则失败计数清零 (否则"第 N 次"语义会跨天累积);
- 触发范围：**异常退出/崩溃**才计入失败;`sc stop` 这类受控停止不计入
  (F15 形态下停机以 `Stopped` + `NO_ERROR` 报告，成功受控停止保持成功码)。
- 语义对照 (DESIGN §8.6):v0.1 停止基线 = `TerminateJobObject`/`TerminateProcess`
  + 审计日志;`console = true` 的目标才可能收到 CTRL_BREAK(不保证生效，超时照常
  升级)。对 agent 本体 —— 见 §5 两形态对比。

## 4. 卸载

```powershell
Stop-Service service-watch -Force      # SCM 控制处理入口执行停机
sc.exe delete service-watch           # 标记删除,句柄释放后符号链接消失
Remove-Item -Recurse -Force C:\service-watch    # 含 journal.jsonl 与 data\agent.log,确认后再删
# 被监管子进程保留(观察者外置):Get-Process 查看,由人工或外部机制接管
```

## 5. 服务入口与停机语义

原生 SCM 服务部署使用 `--features windows-service` 构建，并通过 `--service-run` 进入 dispatcher 与 control handler。标准构建支持控制台运行，传入 `--service-run` 时退出 1。SCM 服务程序需要 dispatcher、ServiceMain 和控制处理入口。[Microsoft 服务程序任务](https://learn.microsoft.com/en-us/windows/win32/services/service-program-tasks)

`sc stop` 或 `Stop-Service` 发送 `SERVICE_CONTROL_STOP`，handler 调用 `runtime::request_shutdown()`，随后停止采集、终止调度、排空告警并等待 journal。停机等待受窗口限制，超时和持久化错误写日志。正常停止报告 `Stopped` 与成功码，运行故障报告错误码。被监管子进程使用不带 `KILL_ON_JOB_CLOSE` 的 Job Object，agent 退出时保留运行。

安装脚本配置 `failure actions` 和 `failureflag 1`，覆盖崩溃以及报告 `Stopped` 时携带非零错误码的退出。成功的受控停止保持成功码。修改该 flag 的生效时点按系统文档确认。[Microsoft 失败恢复标志](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/ns-winsvc-service_failure_actions_flag)

默认采集与 Windows SCM 模式的 CI 编译线已加入工作流 (cross-check 交叉编译 +
windows runner 单测)。SCM 安装、启动、停止、优雅停机、热重载、错误退出自动
恢复与 Job Object 孤儿存活的自动化验收见 §5.1;交互式 console 事件演练与
真实目标服务场景仍需 Windows 真机人工验收。本地 macOS 的交叉 `cargo check`
只提供编译证据。

### 5.1 CI SCM 演练 (F36,`.github/workflows/windows-scm.yml`)

windows-latest runner 用**同一份 install-service.ps1**(人工用法零改动，经
`-InstallDir / -ConfigPath / -DataDir / -ServiceName` 参数化安装) 在每次
push/PR 上自动演练 SCM 生命周期，断言链：真实脚本安装 (New-Service +
failure actions + Start-Service + /ready 轮询)→ `sc query` RUNNING
(binPath 含 `--service-run`、`sc qfailure` restart/5000)→ `GET /health`
200 → 服务模式文件日志 (启动标记) 与 journal.jsonl(spawn 事务行) 落盘 →
`sc stop` → 轮询 STOPPED(≤60s,StopPending hint 30s 的 2 倍)→ `/health`
拒绝连接 (进程确已退出)→ agent.log 停机标记 (`in-process shutdown
requested` / `shutdown complete` / `reason=Clean`)→ **Job Object 孤儿断言**
(监督子进程 ping -t 在 agent 退出后必须存活 —— 观察者外置契约)→ 服务已存在
时重装 fail-fast(脚本 §3 的"已存在"守卫，断言匹配 ASCII 片段 `(state=`
—— CI runner OEM 代码页 CJK 有损编码免疫)→ `sc delete` → 按"先 delete 再
install"的文档化重装路径成功 (含 9170 端口重绑)→ **热重载断言**(POST
/v1/reload 增量拓扑 → `/status` 反映新 check)→ **错误退出恢复**(强杀进程 →
SCM failure action 自动拉起 → /health 恢复)→ 卸载清理 (失败路径也执行，并
dump 服务状态/qc/SCM System 事件日志/日志尾部/journal 尾部到 CI 输出)。

**不覆盖**(仍属人工验收):交互式 console 事件演练、真实目标服务场景。
(原「failure actions 实际触发」已由错误退出恢复断言覆盖;Job Object 的
存活语义已由孤儿断言覆盖，交互式 console 事件注入除外。)journal 断言口径与实现语义对齐：监督目标
spawn 事务 (SpawnIntent/SpawnOutcome) 是确定性落盘行;优雅停机不写专门
journal 行 (drain 窗口超时才写 audit),停机证据 = agent.log 停机标记 +
SCM STOPPED。

## 6. 日志与事件查看

- **服务模式 = 文件日志**(F15):服务无 console,tracing 经 `--log-file` 追加写
  文件 (安装脚本固定为 `<DataDir>\agent.log`;EnvFilter 同 console 形态，
  `RUST_LOG` 可调)。事件类信息 (incident/restart/fatal/reset/audit) 以
  `C:\service-watch\data\journal.jsonl` 为准;运行指标用 `monitorctl metrics`。
  Windows 事件日志/ETW 写入未实现 (F15 已知留白);服务生命周期由 SCM 留痕兜底
  (见下)。
- **Windows 事件日志**(SCM 自身对服务生命周期留痕):

```powershell
# 服务崩溃/异常退出(含退出码)—— 事件 ID 7031/7034/7036
Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Service Control Manager'} -MaxEvents 20 |
  Format-Table TimeCreated, Id, Message -AutoSize

# 服务失败恢复动作执行记录同样出现在 System 日志,按 Message 搜服务名:
Get-WinEvent -FilterHashtable @{LogName='System'} -MaxEvents 200 |
  Where-Object { $_.Message -match 'service-watch' } |
  Select-Object TimeCreated, Id, Message
```

- 应用层诊断：`monitorctl status` / `monitorctl metrics --prom`;崩溃转储按系统
  默认 WER 设置 (生产上可配 LocalDumps 收集 monitor-agent.exe 的 dmp)。

## 7. 常见故障表

| 现象 | 诊断 | 处置 |
|---|---|---|
| `sc create` 报 1073(服务已存在) | 重复安装 | `sc.exe delete` 后重装，或换 `-ServiceName` |
| 服务启动后立即停止 (退出码 1),事件日志/日志文件见 "service mode requires Windows + windows-service feature" | binPath 带 `--service-run` 但二进制是标准构建 (无 F15 feature) | 按 §1 用 `--features windows-service` 重编，替换 exe 后 `sc start` |
| 服务启动后立即停止 (退出码 1),日志文件见 config error | 配置错误 | 事件日志 7031/7034 可见退出码;`--check-config` 修配置 |
| 反复重启 (约 5s 间隔) | failure 动作生效中，持续启动失败 | 见上;`sc qfailure` 看计数 (24h 无失败自动清零);修复根因为主，重跑 `sc.exe failure ... reset= 86400 actions= ...` 仅重置策略不计数 |
| bind 失败 (9170 被占) | 旧实例或其他进程占用 | `netstat -ano | findstr :9170` → `tasklist /fi "PID eq <pid>"`;释放或改 `[control].listen` |
| `monitorctl` unreachable(退出码 4) | `[control].enabled=false` / 地址不一致 / 服务没起 | `Invoke-RestMethod http://127.0.0.1:9170/health` 定位 |
| `monitorctl metrics` 连接被拒但服务 running | 用了降级构建 (无 control-http feature) | 换默认 feature 构建 (需 NASM+CMake，见 §1) |
| journal 没有增长且日志 (若有) 有写入失败 | DataDir 权限/磁盘满 | 专用账户跑 `icacls` 授权;检查磁盘;查看 journal 错误指标和退出原因，恢复权限或磁盘空间后重启 |
| 升级后 Fatal target 不拉起 | 终态闩锁跨重启保留 (DESIGN §8.7) | 设计行为;修根因后 `monitorctl reset <target>` |
| NASM 报 `unrecognized` / CMake 缺失 | aws-lc-rs 构建依赖缺失 | 见 §1;确认 PATH 后重跑构建 |
| SCM 目标一直 CrashLoop，日志见 spawn 失败 | 服务名不存在 (1060)/账户无启停权限/构建未启用 `scm-target` | `sc query <name>` 核对服务名;检查账户权限;按 §8 确认构建 feature |

## 8. SCM 目标监控 (原生 Windows Service 目标)

除"spawn 一个本地可执行文件"外，agent 还可以把**已安装的 Windows 服务**作为
supervise 目标：`service.windows_service` 填 SCM 服务名 (`sc create <name>` 的
名字，非显示名;`sc query` 可查)。启停完全交给 SCM,agent 不再 spawn 本地
进程 —— 这是 ROADMAP「原生 Windows Service 目标恢复」的目标类型，与 F15
(agent 自身的服务形态) 互为独立：前者监控第三方服务，后者是 agent 自己的
SCM 入口。

### 8.1 构建

`scm-target` 是 monitor-core 的 feature，默认关闭 (默认构建零影响),仅在
`cfg(windows)` 下拉入 `windows-service` crate。构建同时支持 F15 服务形态与
SCM 目标的 agent:

```powershell
cargo build --release -p monitor-agent --features windows-service,monitor-core/scm-target
```

(仅监控 SCM 目标、不需要 agent 自身服务形态时，`--features monitor-core/scm-target` 即可。)

### 8.2 配置

```toml
[[service]]
name = "w3svc"                # monitor 内部目标名 (与其它 service/check 空间独立)
windows_service = "W3SVC"     # SCM 服务名 (sc create 的名字，非显示名)

[service.restart]             # 恢复策略照常适用
stop_grace = "30s"
max_restarts = 5
```

校验规则 (违反即配置错误，退出码 1):

- `windows_service` 与 `command` **二选一**;
- SCM 管理启停，`args` / `workdir` / `env` / `console` / `activate` 一律
  不支持 (配置即报错);
- `depends_on` / `restart` 照常适用 (启动编排与恢复策略语义不变;
  `hung_action = "activate"` 因 activate 互斥而不可用)。

### 8.3 启停与存活语义

| 操作 | 语义 |
|---|---|
| 启动 (spawn) | `Start("")`;服务已 Running / 启动已在途视为成功 (幂等，审计记 outcome) |
| 存活 (liveness) | 每轮 `QueryStatus == SERVICE_RUNNING` 即证据，替代 sysinfo 快照证据 |
| 停止 (signal_stop) | 发 `Stop` 控制码即返回 (不阻塞调度循环);停止确认由 QueryStatus 轮询驱动，`stop_grace` 超时升级 |
| 强杀 (force_kill) | **没有更强手段**:再次 `Stop`(如实降级，审计注明) |
| 退出判定 | `SERVICE_STOPPED` 视为一次退出 (无退出码);START_PENDING / STOP_PENDING 视为过渡态，不误报 |

死亡检测、backoff、重启预算、Fatal 闩锁与普通目标完全一致 (健康的 bind
check 照常联动)。区别:SCM 目标没有 `(pid, start_time)` 进程身份 ——
journal 不落进程身份、快照身份采纳/孤儿对账不适用;控制面 restart /
monitorctl restart 的"优雅停 → 拉起"语义不变。

### 8.4 限制

- 权限:agent 账户需对目标服务有 `SERVICE_START` / `SERVICE_STOP` 权限
  (默认 LocalSystem 足够;§2 的专用账户需额外授权或用服务 ACL `sc sdset`);
- 构建门槛：`scm-target` 关闭或非 Windows 构建时，配置可加载，但 spawn
  诚实降级为错误 —— 目标按"启动失败"进 CrashLoop → 预算 → Fatal 告警，
  不假装成功 (liveness/告警路径照常);
- 开销：每次 QueryStatus 是一次本地 SCM RPC(毫秒级);is_running 每轮多次
  调用，服务数量极大时留意 `[collect].interval`;
- 可观测性:SCM 目标无退出码/stdout 可读，诊断结合 Windows 事件日志 (§6)
  与服务自身日志;
- 停机边界:agent 优雅停机只停**本会话启动过**的 SCM 服务 (500ms 轮询，
  上限 stop_grace);外部预先在运行的服务不由 agent 停机 (观察者外置原则)。

## 业务服务崩溃排查

安装脚本注册的 Agent 将 INFO 日志追加到数据目录下的 `agent.log`。保留 INFO 级别。
搜索 `service child observed` 可查服务名、启动器 PID、业务 PID、映像名和启动时间（Unix 秒）。
搜索 `child process exited` 可查受监管 PID 的退出码、十六进制值、运行时长、是否请求过停止及最后一次非空子进程样本。
使用 `cmd.exe /c start /wait` 时，退出码属于 cmd。非零退出和快速退出都不能单独证明崩溃。
采样间隔内启动又退出的进程可能没有关联记录。此时优先查 Windows Application Error 事件。

### 启用转储

在目标 Windows 上以管理员身份运行 64 位 PowerShell。先准备本地目录
`C:\service-watch\dumps`，限制为管理员、SYSTEM 和需要写入的服务账号可访问。
转储可能包含密钥、玩家数据及其他进程内存，禁止放在 Web 根目录或公开上传。
先核实可用空间、目录 ACL 及现有 WER 策略，再在本脚本目录执行：

```powershell
Get-Acl C:\service-watch\dumps | Format-List
.\service-dumps.ps1 -Enable -WhatIf
.\service-dumps.ps1 -Enable
```

脚本按当前部署的六个 EXE 名配置 [WER LocalDumps](https://learn.microsoft.com/windows/win32/wer/collecting-user-mode-dumps)，
不修改全局默认值。规则影响本机所有同名程序，gs 和 sns 共用 GameServerD.exe 规则。
可通过 `-Images GameServerD.exe` 限定范围。默认 Mini、DumpCount 5，数量不等于磁盘容量上限。
需要完整堆时可在首次配置时指定 `-Type Full -Count 2`。已有冲突配置会中止，执行中失败需核查已写入项。
回退时仅移除本次新建的 LocalDumps 下对应 EXE 子键，保留其他策略。
自定义崩溃处理、自动调试、强杀、正常退出或卡死可能没有 WER 转储。
先在预发布环境验证实际写入和恢复耗时。

### 查询与定位

```powershell
Select-String -Path C:\service-watch\data\agent.log -Pattern 'service child observed|child process exited'
.\service-dumps.ps1 -Hours 48 | Tee-Object -FilePath C:\service-watch\data\crash-report.jsonl
```

查询按需导出 Application Error 1000 具名字段和符合 `映像.exe.PID.dmp` 格式的文件元数据。
自定义目录或映像列表时，查询需传入相同的 `-Folder`、`-Images`。每次导出会覆盖同名报告。
核对时间、PID、AppPath 和映像版本，尤其注意 PID 复用和两个同名实例的路径差异。
在 WinDbg 打开对应 DMP，载入该构建的 EXE、DLL 和匹配 PDB，执行 `.reload /f`、
`!analyze -v`、`.ecxr`、`k`。按版本、故障模块、异常码、偏移和调用栈归类，
将触发条件转为回归用例，发布后对照相同故障是否再次出现。

## Private Bytes 高水位抓取和低峰回收

用 [PrivateUsage](https://learn.microsoft.com/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex) 判断进程私有提交量的趋势，Working Set 只作驻留量参考。每个实例分别设置 Private Bytes 通知水位和全量转储水位，后者不低于前者。根据高峰业务量、进程位数、提交上限、同机其他实例和剩余空间定值。模板中的 4096/2048 MiB 仅为语法示例。

### 1. 选择实例并生成检查

用 Windows PowerShell 5.1 x64 在目标主机执行。先确认 Agent 正在托管根进程，目标和目录由实际部署决定。下方以部署包中的脚本为例。为两个实例分别运行，不要仅按 EXE 名全局查找。

```powershell
$guard = 'C:\service-watch\private-memory-guard.ps1'
$gs = @{
    Target = 'gs'
    ImagePath = 'D:\server\GameServer201\GameServerD.exe'
    AlertMiB = [int](Read-Host 'gs 飞书水位 MiB')
    DumpMiB = [int](Read-Host 'gs dump 水位 MiB')
}
$sns = @{
    Target = 'sns'
    ImagePath = 'D:\server\GameServer\SnsServerD.exe'
    AlertMiB = [int](Read-Host 'sns 飞书水位 MiB')
    DumpMiB = [int](Read-Host 'sns dump 水位 MiB')
}
& $guard -Mode PrintCheck @gs
& $guard -Mode PrintCheck @sns
```

若 SNS 现用 GameServerD.exe，只改上面的 SNS 映像路径为实际名称，再生成检查。不要为此重命名程序。把输出合并到现有 Agent TOML，已有同名检查时原位替换，保留原有服务命令、目录、TCP 检查及飞书凭据。先检查配置，升级到带 Private Bytes 功能的 Agent，在维护窗口生效。已运行新版时仅增改检查可热重载，修改 webhook 或采集参数需重启。

```powershell
C:\service-watch\monitor-agent.exe --check-config C:\service-watch\config.toml
```

`[alert]` 使用 `webhook_format = 'feishu'`、真实机器人地址及对应签名密钥。若有路由，确认 gs-private 和 sns-private 由飞书接收。达到阈值即失败，警告、升级、重通知、静默与恢复按原有告警配置执行。探针只取指定服务根进程或直接子进程中唯一同名的映像。多匹配、无法读取、跨平台缺测均跳过，不产生虚假恢复。独立检查不进入重启状态机。不要同时使用旧的 mem_threshold_mb 来做这项告警。

### 2. 核对前置条件

- 从 [Microsoft Sysinternals](https://learn.microsoft.com/sysinternals/downloads/procdump) 获取 ProcDump，默认路径为 `C:\service-watch\tools\procdump64.exe`。使用任务账户手动完成首次启动和许可确认。脚本会验证 Microsoft 签名。
- 创建专用目录 `C:\service-watch\guard\gs` 和 `C:\service-watch\guard\sns`。脚本、工具、输出及父目录仅授予受信任的运维账户和 SYSTEM 所需权限。禁止普通用户写入或替换脚本和工具。全量 dump 可能含用户数据与密钥，限制读取、加密保管、限时销毁，不要上传到飞书。
- 当前脚本固定访问本机 HTTP 回环 9170。若配置 Bearer，在受限目录 `C:\service-watch\guard\agent-token.txt` 写入一行 Agent 令牌，不放入任务参数。任务使用当前账户 S4U 最高权限，要求允许批处理登录、可访问目标进程及本地文件。不要使用网络盘、EFS 或需要交互的凭据。
- 低峰重启会中断业务，确认游戏存盘、连接排空、依赖级联和重启宽限期。脚本不执行游戏业务存盘。先在测试实例验证 cmd 启动器退出时子进程也被回收。

### 3. 预览、启用与停用

```powershell
& $guard -Mode Preview @gs
& $guard -Mode Preview @sns
# 核实预览和维护窗口后，按需分别注册
& $guard -Mode Install @gs
& $guard -Mode Install @sns
Get-ScheduledTask -TaskName 'ServiceWatch-PrivateBytes-*' | Get-ScheduledTaskInfo
```

- 每分钟采样一次，按目标名、映像完整路径、根进程和业务进程 PID、启动时间及父子关系核实。每实例 history.jsonl 记录 Private Bytes 和操作结果，约 10 MiB 轮转一代。
- 到达高水位执行 `procdump64.exe -ma PID 文件`。单个进程实例成功抓取一次，尝试间隔至少 30 分钟。每实例目录最多 3 份 dmp（含未完成文件），磁盘可用空间至少为当前 Private Bytes 的两倍加 5 GiB。实际全量文件可能更大。空间或数量不满足时记录跳过，不自动删除证据。定期检查并安全归档。抓取可能暂停进程。
- 每天当地时间 **04:30 至 04:35 之前**执行一次回收，与当天是否超限无关。只处理已运行至少 15 分钟、处于 Running 状态的托管实例。先抓取再复核时间和身份，超出窗口不补重启。经 Agent 的 `POST /v1/restart/{target}` 排队，最长 90 秒核对新身份和 Running。202 仅表示入队。请求前写入日期标记，失败或结果不确定时当天不自动重发，人工检查日志。两个任务默认同一时间，如不能同时重启，单独给 SNS 指定经批准的 `-RecycleAt`。
- 调整参数时先 Remove 再 Install。停用不会删除转储或趋势，也不会移除 Agent 的飞书检查。

```powershell
& $guard -Mode Remove -Target gs
& $guard -Mode Remove -Target sns
```
