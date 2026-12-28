# 跨平台构建与出包

## 从 GitHub Actions 构建

打开 [release 工作流](https://github.com/houseme/service-watch/actions/workflows/release.yml)，选择 Run workflow、分支、package 和 target。手动运行仅上传 Actions 构建产物，不创建或修改 GitHub Release。每个目标有一份 `dist-<package>-<target>` 产物，下载后取出其中的部署包和 `SHA256SUMS-<target>`。Unix 用户应解开内层 tar.gz 以保留执行权限。

| package | 每个目标的输出 |
| --- | --- |
| monitor-server | 仅构建 Server，含可选 PostgreSQL 支持、内嵌看板、配置示例、使用指南和 PILOT.md 验收清单 |
| monitor-desktop | 独立 GPUI 只读查看器，连接已运行的本机 Server，附带 FLEET.md |
| monitor-agent | 附带 agent.observe.toml 和 DIAGNOSTICS.md，启用深度采集，Windows 还启用服务入口和 SCM 目标 |
| monitor-updater | 仅构建升级器，含配置示例和升级指南 |
| monitorctl | 仅构建命令行工具及使用指南 |
| split | 五个独立包 |
| bundle | 一个包含五个程序的统一包 |
| both | 统一包和五个独立包，默认选择 |

每个包附带 LICENSE。Linux 按组件附带 systemd 模板，macOS 的 Agent 附带 launchd 模板，Windows 的 Agent 和统一包附带双击启动脚本 `start-service.cmd` 和安装脚本 `install-service.ps1`。Server 可在没有本机 Agent 和 PostgreSQL 时启动。Windows Server 是前台进程，Agent 的 SCM 安装脚本只适用于 Agent。

| 目标系统 | x86_64 | ARM64 | 压缩格式 |
| --- | --- | --- | --- |
| Linux GNU | x86_64-unknown-linux-gnu | aarch64-unknown-linux-gnu | tar.gz |
| macOS | x86_64-apple-darwin | aarch64-apple-darwin | tar.gz |
| Windows MSVC | x86_64-pc-windows-msvc | aarch64-pc-windows-msvc | zip |

target 选 all 时执行上述六个独立构建。每个目标在匹配架构的 [GitHub 托管运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)上构建。Linux 以 Ubuntu 24.04 为构建环境，未承诺旧 glibc 或 musl 兼容性。Windows ARM64 构建依赖 clang-cl。所有构建使用稳定版 Rust 和已提交的 Cargo.lock。

例如只构建 Linux ARM64 Server：

```bash
gh workflow run release.yml --ref main -f package=monitor-server -f target=aarch64-unknown-linux-gnu
```

包名形如 `monitor-server-<版本>-aarch64-unknown-linux-gnu.tar.gz`。解压并进入包目录后可直接验证并启动：

```bash
./monitor-server --config server.example.toml --check-config
./monitor-server
```

第二条命令使用空清单。要连接示例中的本机 Agent，请改用 `./monitor-server --config server.example.toml`。详见[多节点部署](FLEET.md)。

## 桌面端与后台服务

仅需查看器时，可选择单个目标或全部六个架构。例如构建当前分支的独立桌面包：

```bash
gh workflow run release.yml --ref main -f package=monitor-desktop -f target=all
```

- macOS 包含 `Service Watch.app`，已做临时签名和解压后签名验证，未经过 Developer ID 分发签名或公证。默认连接 127.0.0.1:9180，指定其他端口可运行 `"./Service Watch.app/Contents/MacOS/monitor-desktop" --connect 127.0.0.1:9181`。
- Windows 在桌面会话中运行 `monitor-desktop.exe`，无需将查看器注册为 Windows 服务。
- Linux 桌面运行 `./monitor-desktop`，需要图形会话、可用的 GPU 驱动及字体、X11 或 Wayland 等运行库。构建依赖见 [Ubuntu 脚本](../.github/scripts/desktop-deps.sh)。
- 统一包提供两个独立入口。先启动 `monitor-server`，再运行查看器。发布的 Server 继续使用无图形依赖的 postgres 构建，单一进程内的 `monitor-server --desktop` 需要按[桌面指南](FLEET.md#gpui-本地桌面看板)另行构建。运行查看器不会启停本机 Agent。

## 标签发布与升级兼容

只有推送与工作区版本对应的 `v<版本>` 标签才发布 Release。发布流程固定构建全部目标的 both 模式。打包脚本在上传前重新解压，校验组件集合与二进制摘要。发布任务核对每台运行器的校验文件并验证全部 36 个压缩包，生成合并的 SHA256SUMS。仅正式版生成六份 latest-目标.json。任一构建或校验失败，发布任务不会继续。

统一包及其根目录延用 `service-watch-<版本>-<目标>`。独立包使用程序名称作为前缀。[升级器](UPDATER.md)的 GitHub 模式和自动生成的清单只使用统一包。独立 Agent 包用于人工部署，不要将其链接用作升级器的 direct 来源。

## 本地复核

在仓库根目录使用本机 Rust 工具链和 PowerShell 7.3 或更新版本。以下命令仅构建当前主机的 Server：

```powershell
$target = ((rustc -vV | Select-String '^host: ').Line -split ' ')[1]
$version = ((cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages | Where-Object name -eq 'monitor-agent').version
cargo build --release --locked -p monitor-agent --bin monitor-server --no-default-features --features postgres
./.github/scripts/package.ps1 -Target $target -Version $version -Package monitor-server -Bin target/release -Output dist-server
```

输出目录须为新目录。打包脚本只负责组装已有二进制，指定 Target 不会进行交叉编译。CI 另在三系统检查轻量 Server 和 PostgreSQL 版 Server，并在 Windows 验证 Server 从 SCM Agent 读取状态及独立退出。

## 候选版发布

2026-12-28 核对的候选版本为 [0.4.0-rc.2](releases/0.4.0-rc.2.md)。先用手动工作流选择 both 和 all，检查六个目标的包与校验值。手动构建不会创建 GitHub Release。

正式授权发布候选版后，推送与工作区版本一致的标签 `v0.4.0-rc.2` 将触发预发布。工作流将其标为 Pre-release，禁止设为 Latest，也不生成稳定版升级清单。重跑时若已有同名正式 Release，上传会停止。候选版应手动安装，回退前保留原二进制及配置和数据备份。
