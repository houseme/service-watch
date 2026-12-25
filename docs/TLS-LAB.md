# 从零验证 Agent 与 Fleet 双向认证

本实验在一台机器上启动一个只做 TCP 检查的 Agent 和一个 Fleet Server。只监听回环地址，不托管业务进程，不访问外部服务，不修改系统信任库。最终应看到节点在线、探测通过、重复编号被拒绝。

在 Linux 或 macOS 使用 Bash、OpenSSL、支持 PEM 客户端证书的 curl 和 jq。从仓库根目录执行，要求 29170、29180 两个端口空闲。已安装程序时，跳过构建，将 `SW_BIN` 指向包含三个程序的绝对路径。Windows 服务的安装与证书访问权限见 [Windows 部署](DEPLOY-WINDOWS.md)和[生产切换](TLS-ROLLOUT.md)。

```bash
export RUSTUP_TOOLCHAIN=stable
cargo build --release --locked -p monitor-agent --features server --bins
cargo build --release --locked -p monitorctl
export SW_BIN="$PWD/target/release"
```

## 一次跑完

将下方整段复制到同一 Bash 会话。它在临时目录中创建有效期一天的独立测试 CA，给两个监听端、轮询器和操作员分别发证。不要在生产使用这些测试身份。退出时只停止本次启动的两个程序，删除本次创建的目录。需要留证时，在退出前将脱敏的检查结果另存，切勿复制私钥。

```bash
(
set -euo pipefail
umask 077
: "${SW_BIN:?请先设置 SW_BIN}"
for app in monitor-agent monitor-server monitorctl; do
  test -x "$SW_BIN/$app" || { echo "缺少 $app"; exit 1; }
done
for app in openssl curl jq; do command -v "$app" >/dev/null; done
lab=$(mktemp -d /tmp/service-watch-tls.XXXXXXXX)
ap= sp=
stop_lab() {
  for pid in "$sp" "$ap"; do
    if [[ -n "$pid" ]]; then
      kill -TERM "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  rm -rf -- "$lab"
}
trap stop_lab EXIT
cd "$lab"
openssl req -new -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
  -days 1 -subj '/CN=Service Watch Lab CA' -addext 'basicConstraints=critical,CA:TRUE' \
  -addext 'keyUsage=critical,keyCertSign,cRLSign' -keyout ca.key -out ca.crt
printf '%s\n' 'basicConstraints=CA:FALSE' 'extendedKeyUsage=serverAuth' \
  'subjectAltName=IP:127.0.0.1,DNS:localhost' > server.ext
printf '%s\n' 'basicConstraints=CA:FALSE' 'extendedKeyUsage=clientAuth' > client.ext
for name in agent fleet poller operator; do
  case "$name" in agent|fleet) purpose=server ;; *) purpose=client ;; esac
  openssl req -new -nodes -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
    -subj "/CN=$name" -keyout "$name.key" -out "$name.csr"
  openssl x509 -req -days 1 -in "$name.csr" -CA ca.crt -CAkey ca.key \
    -CAcreateserial -extfile "$purpose.ext" -out "$name.crt"
  openssl verify -CAfile ca.crt -purpose "ssl$purpose" "$name.crt"
done
export SERVICE_WATCH_TOKEN=$(openssl rand -hex 32)
export SW_LAB_VIEWER=$(openssl rand -hex 32)
cat > agent.toml <<EOF
[agent]
data_dir = "$lab/data"
[control]
enabled = true
listen = "127.0.0.1:29170"
token = "$SERVICE_WATCH_TOKEN"
tls_cert = "$lab/agent.crt"
tls_key = "$lab/agent.key"
client_ca_cert = "$lab/ca.crt"
[[check]]
name = "local-port"
kind = "tcp"
addr = "127.0.0.1:29170"
interval = "2s"
timeout = "500ms"
EOF
cat > fleet.toml <<EOF
listen = "127.0.0.1:29180"
interval_secs = 2
tls_cert = "$lab/fleet.crt"
tls_key = "$lab/fleet.key"
client_ca_cert = "$lab/ca.crt"
[[users]]
name = "observer"
role = "viewer"
groups = ["lab"]
token_env = "SW_LAB_VIEWER"
[[nodes]]
name = "local"
group = "lab"
url = "https://127.0.0.1:29170"
token_env = "SERVICE_WATCH_TOKEN"
tls = { ca_cert = "$lab/ca.crt", client_cert = "$lab/poller.crt", client_key = "$lab/poller.key" }
EOF
"$SW_BIN/monitor-agent" --check-config agent.toml
"$SW_BIN/monitor-server" --config fleet.toml --check-config
"$SW_BIN/monitor-agent" --config agent.toml >agent.log 2>&1 & ap=$!
"$SW_BIN/monitor-server" --config fleet.toml >fleet.log 2>&1 & sp=$!
agent=https://127.0.0.1:29170
fleet=https://127.0.0.1:29180
tls=(--noproxy '*' --max-time 3 --cacert ca.crt --cert operator.crt --key operator.key)
ctl=("$SW_BIN/monitorctl" --url "$agent" --ca-cert ca.crt --client-cert operator.crt --client-key operator.key)
for i in {1..30}; do
  kill -0 "$ap" "$sp"
  if printf 'Authorization: Bearer %s\n' "$SW_LAB_VIEWER" |
     curl -fs "${tls[@]}" -H @- "$fleet/v1/nodes" >nodes.json &&
     jq -e 'length==1 and .[0].state=="online" and .[0].ready==true' nodes.json >/dev/null; then
    break
  fi
  sleep 0.5
done
jq -e 'length==1 and .[0].name=="local" and .[0].state=="online" and .[0].ready==true' nodes.json
"${ctl[@]}" status --json | jq -e '.ready==true'
id=$(openssl rand -hex 16)
"${ctl[@]}" check local-port --operation-id "$id" --wait 10
"${ctl[@]}" operation "$id" | jq -e '.state=="completed" and .checks_ok==true'
# 证书正确但没有 Bearer 令牌
test "$(curl -sS "${tls[@]}" -o /dev/null -w '%{http_code}' "$agent/status")" = 401
# 受信 CA 正确但未出示客户端身份，连 /health 也应失败
if curl --noproxy '*' --max-time 3 --cacert ca.crt -sS "$agent/health" >/dev/null 2>&1; then
  echo '错误：没有客户端证书仍可请求健康接口'; exit 1
fi
# 查看者不能派发动作
code=$(printf 'Authorization: Bearer %s\n' "$SW_LAB_VIEWER" |
  curl -sS "${tls[@]}" -o /dev/null -w '%{http_code}' -H @- -H 'Content-Type: application/json' \
  -d '{"nodes":["local"],"action":"check","target":"local-port"}' "$fleet/v1/actions")
test "$code" = 403
# 重复编号不会再次执行操作
code=$(printf 'Authorization: Bearer %s\n' "$SERVICE_WATCH_TOKEN" |
  curl -sS "${tls[@]}" -o /dev/null -w '%{http_code}' -H @- -X POST \
  -H "Idempotency-Key: $id" "$agent/v1/check/local-port")
test "$code" = 409
echo 'PASS  双端 mTLS、节点在线、操作回执、拒绝访问和防重复提交'
)
```

## 如何读结果

| 证据 | 能够确认的行为 |
| --- | --- |
| 4 次证书验证均显示 OK | 测试证书链及预期用途可用 |
| local 节点 online、ready 为 true | Server 持轮询证书和 Agent 令牌读取概览 |
| completed 且 checks_ok 为 true | 指定的 TCP 端口可建立连接。它不检验业务 HTTP 响应内容 |
| 缺客户端证书失败，缺令牌返回 401 | 握手与应用认证分别生效 |
| viewer 收到 403，重复编号收到 409 | 角色限制与命令去重分别生效 |

如果 curl 无法读取 PEM 私钥，检查 `curl -V` 和本机 TLS 后端。节点离线时先看 [故障定位表](TLS-ROLLOUT.md)，勿用关闭校验来消除错误。切换到单向 TLS 做对照时，两个监听端都移除 `client_ca_cert`，所有客户端仅保留 CA，并相应修改无客户端证书的预期结果。
