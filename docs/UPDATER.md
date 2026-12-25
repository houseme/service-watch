# Agent 安装包升级与自动回滚

候选版本（例如 `0.4.0-rc.1`）请手动安装。GitHub、manifest 和 direct 三种来源都只接受正式版作为升级目标，候选版不提供 latest 清单。

`monitor-updater` 是部署在 Agent 主机上的独立程序。可以在本机执行一次升级，也可以由 [Server](FLEET.md) 发起串行批次。Agent 和 Server 均可在没有升级器的情况下运行。升级器仅替换现有的 `monitor-agent`，不安装系统服务，不替换 Server、CLI 或升级器自身，也不迁移配置、业务数据或 journal。

升级器支持原生 HTTPS 和 mTLS。监听端、访问 Agent 的就绪探测和下载镜像分别使用独立配置，见 [TLS 部署指南](TLS.md)。

## 1. 安装前确认

本轮恢复格式为 `service-watch-jsonl-checkpoint-2`，检查点包含操作回执。切换前升级器对新旧 Agent 都运行 `--state-format` 和 `--check-config`。只有双方声明兼容当前恢复协议且均接受配置时才停旧服务。旧版缺少声明时先备份数据，隔离验证配置、状态重放和回退，首次过渡使用手动安装。不要通过删除 journal 或未完成事务强行升级。

| 平台 | 发行目标 | 升级器管理的固定服务 |
| --- | --- | --- |
| Linux | x86_64-unknown-linux-gnu、aarch64-unknown-linux-gnu | systemd 的 service-watch.service，使用 /usr/bin/systemctl |
| macOS | aarch64-apple-darwin、x86_64-apple-darwin | system/com.houseme.service-watch，plist 位于 /Library/LaunchDaemons/com.houseme.service-watch.plist |
| Windows | x86_64-pc-windows-msvc、aarch64-pc-windows-msvc | SCM 的 service-watch |

- 旧版和新版都必须支持 `--version`、`--check-config` 和带 agent_version、status.ready 的 `GET /v1/overview`。先验证旧服务已在运行。自定义服务名、手动启动的进程和仅上报心跳的节点不能直接使用这条升级路径。
- 升级器需要读取系统服务的 PID、进程启动时间和可执行文件路径，能停止和启动该服务，并在安装目录内创建临时文件、硬链接和执行重命名。该目录应为受信任的本地文件系统。Agent 路径必须为普通文件，文件名为 monitor-agent 或 monitor-agent.exe。请确认服务管理器实际运行该路径。自定义权限、文件所有者、扩展属性和 Linux 文件能力不会从旧程序复制到候选文件。
- 升级器以自己的权限执行候选程序的版本和配置检查。仅使用受信任的发布仓库或镜像，限制安装目录、升级器配置、服务定义和密钥的写权限。SHA-256 校验能检查制品是否与预期摘要一致。同一来源的摘要无法独立证明发布者身份。需要单独审核制品时使用 direct 并从可信渠道固定摘要。
- 选择业务允许的维护窗口。替换期间 Agent 会短暂停机。先确认旧版本可以读取新版本可能写入的本机数据。回滚只恢复程序文件，不能撤销数据格式变化。

从仓库根目录构建并复制到独立路径。以下命令适用于 POSIX shell，Windows 使用对应的 exe 文件。

```bash
cargo build --release -p monitor-agent --bin monitor-updater --no-default-features --features updater
```

[配置模板](../config/updater.example.toml)和 [Linux systemd 示例](deploy/systemd/monitor-updater.service)可用于部署。systemd 示例使用 /etc/service-watch/updater.toml 和 /etc/service-watch/updater.env，允许写入 /usr/local/bin。更改安装目录时同步调整 ReadWritePaths。不要让升级器随 Agent 一起停止。

## 2. 选择下载来源

本机配置示例使用 GitHub 最新正式版。将 agent_config 指向实际启动配置。control 必须是回环 IP 的 HTTP 或 HTTPS 源地址。Agent 开启令牌后设置 token_env，变量值为 Agent 的控制令牌。未开启令牌时省略该项。

```toml
agent = "/usr/local/bin/monitor-agent"
agent_config = "/etc/service-watch/config.toml"
control = "http://127.0.0.1:9170"
token_env = "SW_AGENT_TOKEN"

# 仅 serve 需要以下两项
listen = "127.0.0.1:9190"
updater_token_env = "SW_UPDATER_TOKEN"

[source]
kind = "github"
repository = "houseme/service-watch"
```

GitHub 模式调用[最新正式版接口](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)，按本机目标和标签选择同名附件，优先使用附件的 SHA-256 摘要，缺失时读取同一发布的 SHA256SUMS。只支持公开仓库。没有正式版、仅有草稿、缺少目标包或校验值时会停止，不回退到其他平台或预发布版本。

### 自定义最新版本清单

只替换上例中的 [source]，不要在同一文件声明多个来源。

```toml
[source]
kind = "manifest"
url = "https://downloads.example.org/latest-x86_64-unknown-linux-gnu.json"
```

[发布工作流](../.github/workflows/release.yml)为各目标生成 latest-目标三元组.json。自建镜像可先上传版本包，再更新稳定清单。清单的 url 为完整 HTTPS 地址，sha256 为压缩包的 64 位十六进制摘要。以下值仅展示格式。

```json
{
  "version": "1.2.3",
  "target": "x86_64-unknown-linux-gnu",
  "url": "https://downloads.example.org/service-watch-1.2.3-x86_64-unknown-linux-gnu.tar.gz",
  "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
}
```

### 固定下载链接

已知包地址、版本和摘要时使用 direct。每次发布都要更新三项。单个固定包地址不会自动发现新版本。

```toml
[source]
kind = "direct"
version = "1.2.3"
url = "https://downloads.example.org/service-watch-1.2.3-x86_64-unknown-linux-gnu.tar.gz"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
```

版本接受稳定的 X.Y.Z 或 vX.Y.Z。Windows 包为 ZIP，其他目标为 tar.gz。包内路径必须是 `service-watch-<版本>-<目标>/monitor-agent`，Windows 文件名加 .exe。升级器只读取这个普通文件，不按归档路径解压到安装目录。元数据上限 1 MiB，压缩包 256 MiB，Agent 文件 128 MiB。下载只允许 HTTPS。默认最多跟随五次重定向。配置 `download_tls` 后禁止重定向，清单和包必须同源。

## 3. 本机操作

```bash
monitor-updater --config /etc/service-watch/updater.toml check
monitor-updater --config /etc/service-watch/updater.toml install
```

check 输出 installed 和 available，检查版本来源与元数据，不下载完整制品。direct 模式不访问网络。install 获取当前来源提供的版本，拒绝降级。同版本仅检查服务就绪。一次调用只执行一次升级，不后台定期安装。

1. 取得本机独占文件锁，检查是否存在未完成事务。下载并核验压缩包，在同一目录准备候选文件，核对候选版本、配置和旧 Agent 就绪状态。
2. 在安装目录发布 monitor-agent.upgrade-pending 事务目录，保存旧程序的硬链接、安装路径、旧版本和新旧文件摘要。核对服务 PID、启动时间及程序路径，停止旧服务。
3. 替换文件并启动服务。30 秒内需连续两次读到目标版本和就绪状态，且进程身份一致。通过后移除待恢复事务。
4. 替换、启动或就绪检查失败时，校验事务并恢复旧程序，再启动并核查旧版本。即使回滚成功，升级命令也会报告失败。回滚未完成时保留事务，检查服务日志和目录权限后处理。

进程中断时，serve 下次启动会先尝试恢复未完成事务。使用一次性 CLI 时运行以下命令。无待恢复事务时不会操作服务。若外部工具改动了当前文件或备份，恢复会拒绝覆盖，需先人工核查，勿直接删除事务目录。

```bash
monitor-updater --config /etc/service-watch/updater.toml recover
```

## 4. Server 批量升级

启动节点升级器，给它设置独立的 SW_UPDATER_TOKEN。该令牌必须与 Agent 控制令牌不同。serve 只监听回环地址。跨机使用可信 HTTPS 反向代理或受保护的隧道，只允许管理机访问升级接口。代理应允许长时间请求并保留 Authorization 头。

```bash
monitor-updater --config /etc/service-watch/updater.toml serve
```

升级器提供需要 Bearer 认证的 GET /v1/release 和 POST /v1/upgrade。前者返回来源提供的版本，后者只接受一个 version 字段，不能通过请求指定链接、文件路径或命令。客户端断开不会取消已启动的安装。

先按[管理权限配置](FLEET.md#用户批量管理与审计)设置 Server 用户和审计文件，再为每个受管节点增加 updater。下面两个 token_env 分别引用 Server 进程环境中的 Agent 和升级器令牌。

```toml
[[nodes]]
name = "orders-01"
managed = true
url = "https://agent-01.example.org"
token_env = "ORDERS_01_AGENT_TOKEN"
updater = { url = "https://updates-01.example.org", token_env = "ORDERS_01_UPDATER_TOKEN" }
```

在管理机使用 admin 身份提交。建议先选一台节点验证，确认服务与业务正常再扩大批次。

```bash
curl --fail-with-body -H "Authorization: Bearer $SW_ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"action":"upgrade","nodes":["orders-01"],"version":"latest"}' \
  http://127.0.0.1:9180/v1/actions
```

Server 先从第一个节点解析 latest，记录具体版本并按顺序执行。也可传明确的 X.Y.Z。每台升级器都要求本地来源的当前版本与指定版本一致。批次期间出现更新版本时，不会静默改装新版本。内置升级器和外部适配器不能混在同一批次。

| 结果 | 如何处理 |
| --- | --- |
| already_current | 节点已运行目标版本并就绪 |
| verified | 升级器返回成功，Server 复查目标版本及就绪通过 |
| preflight_failed | 核对 Agent 地址、认证、当前版本和就绪状态 |
| updater_http_409 | 查看节点升级器日志，确认版本冲突、校验失败、锁冲突或回滚结果 |
| unknown 或 unverified | 请求结果未知或管理端复核失败。先查看节点实际版本及日志，不要盲目重试 |
| not_attempted | 前序节点未确认成功，后续升级已停止 |

本机回滚由升级器的本机检查触发。Server 复核超时不会自动回滚已在本机确认成功的节点，也不会撤销前面已经成功的其他节点。Server 的外部适配器仍可用于已有部署流程。
