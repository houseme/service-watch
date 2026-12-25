# Linux RSI 验证记录

2026-12-26 在本地编译，先后在 ARM64 Docker 和 x86_64 阿里云 ECS 验证。这里的 RSI 包括服务重启、故障恢复、短时稳定性和组件集成。工作区基于 `7187965` 并包含本轮未提交修改。按本轮要求跳过 24 小时长跑。

## 阿里云双机验证

在上海 B 区使用两台 `ecs.e-c1m1.large` 抢占式实例，每台 2 核、2 GiB 内存、20 GiB ESSD Entry 系统盘，运行 Alibaba Cloud Linux 3。选择 B 区是因为现有交换机可用，且支持更便宜的系统盘。两机设置限价和自动释放兜底。

独立主机分别运行 [Agent](deploy/systemd/service-watch.service) 和 [Fleet](deploy/systemd/monitor-server.service)。Fleet 使用 systemd 的 SupplementaryGroups 读取客户端私钥。两端密钥在各自机器生成，证书由一次性测试 CA 签发。业务访问仅通过内网 mTLS 和令牌，Fleet 控制台仅监听回环。SSH 直连失败后撤销入口，通过云助手执行，使用私有 OSS 短时签名地址下载四个本地程序和两个 unit。两端均校验制品摘要并执行版本检查。

| 场景 | 实际结果 |
| --- | --- |
| 双向认证 | 未提供客户端证书时请求失败。提供正确客户端证书但缺少令牌时返回 401。认证完整时跨机状态与采样均正常 |
| CLI 重启 | 监管的 sleep 从 PID 1339 切换至 1353，回执为 completed / new_instance。未配置业务探针，checks_ok 为空 |
| 子进程异常退出 | 强制结束测试进程后，Agent 拉起 PID 1365，确认仅有一个业务实例 |
| Agent 崩溃接管 | 仅结束 systemd 主进程，Agent PID 从 1332 变为 1381。原子进程 1365 的 PID 与启动时钟值均未改变 |
| 宿主机重启 | ECS 正常重启，Linux boot ID 变化，服务 enabled 且 active，业务进程仅一个。Fleet 在 UTC 20:44:14 观测到离线，20:44:44 重新在线并就绪，之后连续 12 次在线检查通过。该 30 秒是采样观察值 |
| Fleet 重启与去重 | 重启 Fleet 后节点恢复在线，历史接口有新样本。原操作编号仍可查，重复提交返回冲突，业务 PID 952 保持不变 |

上海 B 区查询时每台实例约 0.014 元/小时，系统盘约 0.01458 元/小时，两机合计约 0.05716 元/小时，未计公网流量及临时对象存储。结束时已确认两台 ECS、两块系统盘、专用安全组和临时 OSS 桶全部释放。查询当日账单时两台实例都没有已出账记录，实际费用以结算为准。

本轮未模拟物理断电。云主机未提供可读取的 hwmon 设备，无法验证真实风扇或温度数据。未执行桌面交互、正式版本升级回退或生产业务切换。

## Docker 复现

宿主机需有 Rust stable、cargo portable、目标标准库、jq、Bash 和 Docker。默认用本地已有的 ARM64 `service-watch-agent:local` 镜像作为运行环境。也可通过 `RSI_IMAGE` 指定已有的同架构 Debian Bookworm 类镜像，需包含 Bash、curl、CA 根证书和常用系统命令。镜像中原有的 Agent 不参与验证。

```bash
scripts/verify-linux-rsi.sh
# 在具备 amd64 运行环境时改用以下目标
RSI_TARGET=x86_64-unknown-linux-gnu scripts/verify-linux-rsi.sh
```

[脚本](../scripts/verify-linux-rsi.sh) 在宿主机先编译 release 程序并检查 ABI，再编译测试。仅挂载本次制品和测试程序，容器使用独立 PID 空间、禁用外网、只读根目录、临时工作目录和非 root 身份，限制为 2 核、2 GiB。测试依赖的四个 CARGO_PKG 字段从公开清单读取。容器退出后自动移除，宿主机保留 `target/rsi.*` 下的构建快照以供复核。

## Docker 实测

| 项目 | 结果 |
| --- | --- |
| 本地构建 | ARM64 和 x86_64 GNU/Linux 的 Agent、Server、Updater、monitorctl 均通过 release 编译和 glibc 2.17 ABI 审核。运行验证仅覆盖 ARM64 |
| Rust 测试 | 18 个测试程序共 454 项通过、0 失败、4 忽略。本次容器未执行数据库两项、容量矩阵和编码微基准。前一轮独立验证见[评审记录](REVIEW-2026-12-26.md) |
| 服务重启 | 四个 Agent 各监管一个 sleep 进程。monitorctl 触发重启，回执为 completed / new_instance，PID 从 705 变为 713。未配置业务检查，checks_ok 为空 |
| 故障恢复 | 监管用例覆盖子进程 SIGKILL、崩溃循环、显式绑定 TCP 恢复和依赖级联。另对一个 Agent 发送 SIGTERM，Fleet 在线节点从 4 降至 3，重启后回到 4。原操作回执仍可查 |
| 集成及稳定性 | 12 项 TLS 控制集成测试通过。历史接口有样本，Prometheus 返回内存告警年龄。恢复后每秒核对在线数和首个 Agent 的 ready，共 30 次通过 |

首次脱离 Cargo 运行缺少测试环境字段，已由脚本补齐。另修订 [HTTP 状态范围测试](../crates/monitor-core/tests/http_probe.rs)，原先使用单独的 199 临时响应，可能仅因超时通过拒绝断言。本轮改用 200 对照 201 下界，同时断言实际收到的响应码，覆盖下界、上界及两端之外的结果。

短时采样不能替代 24 小时长跑。容器也未覆盖宿主机重启、systemd 开机接管、真实断电、硬件传感器、桌面 GUI 或真实机器升级回退。

## 需要独立主机时的成本参考

通过阿里云 ECS 的 DescribeSpotPriceHistory 查询上海、杭州、北京部分小规格，再用 DescribeAvailableResource 核对上海库存和系统盘，DescribePrice 核对盘费。下表采用 2026-12-26 北京时间 04:00 的上海 Linux Spot 样本，选择 1 小时保护期。仅用于本次比较，不保证下单时价格或库存。

| 规格 | 架构 | 可用区 | 实例元/小时 |
| --- | --- | --- | ---: |
| ecs.e-c1m1.large | x86，2 核 2 GiB | cn-shanghai-o | 0.009 |
| ecs.e-c1m2.large | x86，2 核 4 GiB | cn-shanghai-o | 0.021 |
| ecs.c8y.large | ARM，2 核 4 GiB | cn-shanghai-e | 0.059 |

短时单机功能验证优先用本地 Docker。需要 systemd 或跨主机验证时，已比较的上海有库存规格中优先考虑第一项。该区该规格可选的 20 GiB ESSD 盘报价为 0.042 元/小时，合计约 0.051 元/小时，不含网络和其他附加费用。入门盘虽有报价但未在可购列表中。连续长跑需考虑实例回收中断，不能把中断前后的样本拼成一次连续验收。参见[阿里云抢占式实例计费规则](https://help.aliyun.com/zh/ecs/spot-instance)。
