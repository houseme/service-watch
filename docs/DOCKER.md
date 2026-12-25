# Docker 部署指南

在仓库根目录运行。使用 Docker Engine 或 Docker Desktop 的 Linux 容器模式、BuildKit、Compose v2.24.4 及以上、Bash 和 OpenSSL。Windows 可在 WSL 中执行。首次源码构建需要访问 Docker Hub、Debian 和 crates.io。无需在宿主机安装 Rust 或 PostgreSQL。

本地交叉编译并隔离验证服务重启、故障恢复与四节点运行，见 [Linux RSI 验证](LINUX-RSI.md)。

## 选择一种部署方式

| 命令 | 服务 | 宿主机入口 |
| --- | --- | --- |
| `./docker-deploy.sh server` | 只运行 Server，初始节点清单为空 | http://127.0.0.1:9180 |
| `./docker-deploy.sh agent` | 只运行 Agent，默认不托管业务进程 | http://127.0.0.1:9170/ui |
| `./docker-deploy.sh both` | 同机启动 Server 和 Agent，自动连接 local 节点 | http://127.0.0.1:9180 |
| `./docker-deploy.sh both-ui` | 同机启动并额外开放 Agent 回环端口 | http://127.0.0.1:9180 和 http://127.0.0.1:9170/ui |
| `./docker-deploy.sh mtls` | 双端 mTLS，独立项目和数据卷 | https://127.0.0.1:9180 和 https://127.0.0.1:9170/ui |
| `./docker-deploy.sh multi` | 4 个 Agent 和 1 个 Server | http://127.0.0.1:9180 和 http://127.0.0.1:9170/ui |

多节点演示包含 local、api-01、api-02、worker-01。新增节点仅在共享网络命名空间的回环端口 9171 至 9173 监听，复用本机 Agent 令牌，每个容器使用独立数据卷。节点共享底层 CPU、内存和网络视图，适合验证节点切换与分组。用 `./docker-deploy.sh multi ps` 查看状态。回到单节点前先执行 `./docker-deploy.sh multi down`，再启动 both-ui。

multi、both-ui 与 both 共用 Compose 项目、配置和数据卷。切换模式会重新创建容器，回到 both 后取消 Agent 端口映射。Server 和双服务模式共用默认宿主机端口，切换前先停止原模式，或修改 SW_SERVER_PORT。首次启动或运行 config 时，脚本先在项目根目录生成权限为 0600 的临时文件，再用硬链接一次性创建 .env。并发启动只保留先写好的凭据，不覆盖已有文件。若文件系统不支持硬链接，请手动准备 .env。已有 .env 时请按 [.env.example](../.env.example) 补全变量。可使用 `openssl rand -hex 32` 分别生成不同令牌。请勿公开 .env、异常断电后遗留的 .env.tmp.* 或包含插值值的完整 Compose 配置。

- 登录 Server 网页或 GPUI 查看器时使用 SW_VIEW_TOKEN。默认角色为 viewer。
- 直接调用 Agent 时使用 SW_AGENT_TOKEN，与 Server 用户令牌分开。浏览器打开 /ui，输入 SW_AGENT_TOKEN。登录页只有静态资源，令牌仅存于当前页面内存。GET /health 与 GET /ui 无需认证，根路径及所有数据接口仍需 Bearer 令牌。
- 端口通过 SW_SERVER_PORT、SW_AGENT_PORT 调整。默认映射只允许宿主机访问。对外提供访问时使用 HTTPS 反向代理或安全隧道。

## 双端 mTLS

使用 [mTLS 覆盖文件](../docker-compose.mtls.yml)、[Agent 配置](../docker-mtls-agent.toml)和 [Server 配置](../docker-mtls-server.toml)。该模式以独立的 Compose 项目 `service-watch-mtls` 运行。默认宿主机端口仍为 9170、9180，需避免与其他模式冲突。

在仓库外准备两个证书目录，分别只读挂载到对应容器的 `/run/tls`。服务进程和健康检查以镜像内的 UID 10001 运行，需要对对应文件有读取权限。目录中仅放部署证书和所需的叶证书私钥，不要放入 CA 签名私钥。

| 子目录 | 文件 |
| --- | --- |
| `agent/` | `ca.crt`、`server.crt`、`server.key`、`health.crt`、`health.key` |
| `server/` | 上述同名文件，另加 `agent-client.crt`、`agent-client.key` 供 Fleet 拉取 Agent |

示例采用一个共同的受信 CA 包。两份 server.crt 的 SAN 都要包含回环 IP 127.0.0.1。每个服务和探针应使用各自身份。为浏览器另行安装受信 CA 和客户端身份。更多说明见 [TLS 指南](TLS.md)。

```sh
export SW_TLS_DIR=/etc/service-watch/docker-tls
./docker-deploy.sh mtls config
./docker-deploy.sh mtls up
./docker-deploy.sh mtls ps
```

健康检查会携带探针证书，Agent 还需要令牌。登录后核对 local 节点在线和采样时效。健康检查失败时先检查证书路径、文件权限、IP 和用途，再检查令牌。下线时保持 `SW_TLS_DIR` 设置并运行 `./docker-deploy.sh mtls down`。

## 启动与检查

默认 Agent 配置将指标写入数据卷中的 `/var/lib/service-watch/metrics-history.jsonl`。如仅需内存历史，可移除 `[metrics].history_path` 并重启。两种 Server 配置均支持并发轮询上限。采集状态和容器可见范围见[诊断指南](DIAGNOSTICS.md)。

以同机联调为例：

```bash
./docker-deploy.sh both
./docker-deploy.sh both ps
curl -fsS http://127.0.0.1:9180/health
```

打开看板并等待一次轮询。local 应显示在线。Server 容器用 `/health` 检查进程存活，允许空清单启动。Agent 容器用配置的令牌请求 `/ready`，等待调度器就绪。若 Agent 持续显示 unhealthy，请检查控制端口、令牌和启动日志。仅检查容器健康不能证明节点已经成功接入。双服务模式让 Agent 共享 Server 网络命名空间，Server 使用 127.0.0.1:9170 轮询 Agent，宿主机只发布 Server 端口。两个容器的进程和数据卷仍分开。

```bash
./docker-deploy.sh both logs
./docker-deploy.sh both down
```

将 both 换为 both-ui、server 或 agent 即可管理对应项目。down 保留命名数据卷。修改配置后重新运行启动命令，如已运行进程未重读挂载文件，先 down 再启动。

## 直接使用 Compose

手动准备 .env，或先执行 `./docker-deploy.sh server config`。以下命令任选其一。

```bash
docker compose -f docker-compose.yml up -d --build --wait
docker compose -f docker-compose.agent.yml up -d --build --wait
docker compose -f docker-compose.yml -f docker-compose.agent.yml -f docker-compose.local.yml up -d --build --wait
```

## 自定义监控目标

- 独立 Server 使用 [docker-server.toml](../docker-server.toml)。按示例配置远程 HTTPS Agent，并在根目录 docker-server.local.env 写入对应 token_env 变量。该文件也可设置 SW_ENROLL_ 开头的签名密钥。远端 Agent 若仅映射宿主机回环地址，需要在其宿主机上配置 HTTPS 代理。参见[多节点接入指南](FLEET.md)。
- 同机模式使用 [docker-local.toml](../docker-local.toml) 覆盖 Server 配置。Server 在容器内显式允许非回环监听，仍要求配置有效用户。默认原生部署保持回环限制。
- Agent 使用 [docker-agent.toml](../docker-agent.toml)。保留 `[control]` 下唯一的 `token = "__SW_AGENT_TOKEN__"` 占位行，入口脚本按行替换并只在 tmpfs 生成运行文件。令牌仅支持字母、数字、下划线和连字符。变更控制面地址、端口或 TLS 设置时同步调整 [就绪探针](../docker-agent-entrypoint.sh) 和对应的 Server 节点地址。检查项和服务路径按容器内环境填写。执行托管程序还需将程序挂载进容器，并为必要的写入路径提供可写卷。
- 默认使用非 root 用户、只读根文件系统和独立命名卷。Agent 的 journal 和 spool 位于 /var/lib/service-watch。Server 的实时状态和事件仍在内存，挂载卷不会自动启用数据库。不要把容器内看到的进程、磁盘和网络视图当作宿主机全量监控。若需要管理宿主机进程，建议直接在宿主机安装 Agent。
- 镜像不含桌面窗口或系统升级器。升级时重建并替换容器。GPUI 可在宿主机上连接已映射的 Server 端口。

## 单独构建镜像

```bash
docker build --build-arg COMPONENT=server -t service-watch-server:local .
docker build --build-arg COMPONENT=agent -t service-watch-agent:local .
```

[Dockerfile](../Dockerfile) 默认从源码编译，Server 开启 postgres 功能，Agent 开启深度采集。直接运行镜像时需挂载运行配置至 /etc/service-watch/config.toml，建议通过 Compose 自动完成挂载及鉴权配置。

若已有可信的 Linux 二进制，可将对应平台的 monitor-server 或 monitor-agent 放入根目录 docker-bin/，在 .env 设置 `SW_BUILD_SOURCE=prebuilt` 后执行相同部署命令。双服务模式需两个文件。二进制应与容器 CPU 架构及 Debian Bookworm 运行库兼容。预编译模式不会转换平台或校验外部制品来源，请预先核对摘要。
