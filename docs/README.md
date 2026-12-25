# service-watch 中文文档中心

适用于当前工作区的 Agent、Fleet Server、monitorctl、桌面查看器和 Updater。首次使用建议先选择[仅采集配置](../config/agent.observe.toml)，确认采集时效、权限和告警路径后，再逐个授权服务恢复。

本轮核查见 [路线图完成度与项目评审](REVIEW-2026-12-26.md)。

## 按任务阅读

| 你要完成的任务 | 从这里开始 | 验收依据 |
| --- | --- | --- |
| 本机查看资源和进程 | [使用说明](USAGE.md) · [排障指南](DIAGNOSTICS.md) | Agent 就绪，采样持续更新，缺测有解释 |
| 首次验证加密接入 | [可运行的双端实验](TLS-LAB.md) · [TLS 配置](TLS.md) | 正确身份可用，错误身份和越权操作被拒绝 |
| 从 HTTP 迁移、换证或回退 | [生产切换手册](TLS-ROLLOUT.md) | 每个调用方向有正反例，旧信任可按计划撤销 |
| 安装为系统服务 | [部署总览](DEPLOYMENT.md) · [Linux](DEPLOY-LINUX.md) · [macOS](DEPLOY-MACOS.md) · [Windows](DEPLOY-WINDOWS.md) | 用实际服务账户检查配置、目录和证书权限 |
| 使用容器验证单机或多节点 | [Docker 部署](DOCKER.md) | 容器健康，授权清单中的预期节点在线 |
| 接入多节点、分组和批量管理 | [Fleet 指南](FLEET.md) · [架构设计](FLEET-DESIGN.md) | 分组可见性、事件时间、操作回执和审计一致 |
| 对接 API 或自动化 | [接口与权限速查](API.md) | 区分握手、授权、入队、执行和业务健康 |
| 处理崩溃、告警或 Fatal | [运行手册](RUNBOOK.md) · [操作核对](OPERATIONS.md) | 新实例身份、预算、探测和通知均有证据 |
| 升级或恢复历史数据 | [升级器](UPDATER.md) · [备份还原](OPERATIONS.md) | 核对程序版本、日志代、样本行数和待投递记录 |
| 出包、试点和交付 | [发布流程](RELEASE.md) · [试点清单](PILOT.md) | 目标平台、回退演练和待验收项分别记录 |

## 先选运行方式

```mermaid
flowchart LR
    CLI["monitorctl / Agent 页面"] -->|查询与操作| Agent["Agent · 9170"]
    Agent -->|检查与恢复| App["本机服务"]
    Agent -->|告警与重投| Hook["通知接收端"]
    Fleet["Fleet · 9180"] -->|拉取概览与授权操作| Agent
    Agent -->|签名心跳| Fleet
    Viewer["浏览器 / 本机桌面"] --> Fleet
    Fleet -->|可选归档| PG["PostgreSQL"]
    Fleet -->|受控升级| Updater["Updater · 9190"]
    Updater -->|核对版本与就绪| Agent
```

- **单机**只需 Agent。monitorctl 连接 Agent。只读观察使用 watch，授权托管使用 service。同名 HTTP/TCP 检查不会自动启用恢复。
- **集中看板**增加 Server。每个节点条目选择拉取或签名上报。上报只传摘要，主动管理需要拉取式接入和显式授权。
- **长期归档**按需启用 PostgreSQL。Agent 的 journal、失败告警队列与 Server 的历史归档各自独立，需要分别备份。
- **计划升级**再增加 Updater。它只管理本机 Agent 程序，服务注册、配置配送、数据迁移与回退验证仍需单独安排。

## 研发与版本记录

配置模板见 [Agent](../config/config.example.toml)、[Fleet](../config/server.example.toml) 和 [Updater](../config/updater.example.toml)。代码约束见 [AGENT.md](../AGENT.md)，实现语义见 [DESIGN.md](../DESIGN.md)，当前范围与未完成验收见 [ROADMAP.md](../ROADMAP.md)。

[历史路线图](ROADMAP-2026-11-18.md)、[历史版本手册](v1/README.md) 和 [候选版说明](releases/0.4.0-rc.1.md)用于追溯。版本与功能核对日期为 2026-12-25。工作区可能包含候选标签之后的改动。部署前检查实际二进制的 `--help`、Agent 的 `--state-format` 和配置预检结果。
