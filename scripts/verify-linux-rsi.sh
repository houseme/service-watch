#!/usr/bin/env bash
# Compile locally, then run only the resulting binaries in a disposable Linux container.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"
target=${RSI_TARGET:-aarch64-unknown-linux-gnu}
case "$target" in
  aarch64-unknown-linux-gnu) platform=linux/arm64 ;;
  x86_64-unknown-linux-gnu) platform=linux/amd64 ;;
  *) echo "Unsupported RSI target: $target" >&2; exit 2 ;;
esac
image=${RSI_IMAGE:-service-watch-agent:local}
args=(--target "$target" --release --locked --workspace --features "monitor-agent/collect-deep-hardware,monitor-agent/postgres,monitor-agent/updater")
cargo portable build --audit --bins "${args[@]}"
out=$(mktemp -d "$PWD/target/rsi.XXXXXXXX")
mkdir "$out/bin" "$out/tests"
chmod 755 "$out"
for name in monitor-agent monitor-server monitor-updater monitorctl; do
  cp "target/$target/release/$name" "$out/bin/$name"
done
cargo portable test "${args[@]}" --tests --no-run --message-format=json-render-diagnostics |
  jq -r 'select(.reason=="compiler-artifact" and .profile.test and .executable!=null) | [.target.name,.executable]|@tsv' > "$out/tests.tsv"
while IFS=$'\t' read -r name file; do
  test ! -e "$out/tests/$name"
  cp "$file" "$out/tests/$name"
done < "$out/tests.tsv"
for suite in supervise_smoke storage_fault tls_control monitor_core; do test -x "$out/tests/$suite"; done
echo "RSI artifacts: $out"
# Cargo normally provides these public manifest fields to the test process.
cargo metadata --locked --no-deps --format-version 1 |
  jq -er '.packages[] | select(.name=="monitor-core") |
    "CARGO_PKG_NAME=\(.name)\nCARGO_PKG_VERSION=\(.version)\nCARGO_PKG_LICENSE=\(.license)\nCARGO_PKG_REPOSITORY=\(.repository)"' > "$out/test.env"
docker run --rm --init -i --network none --platform "$platform" --cpus 2 --memory 2g \
  --env-file "$out/test.env" \
  --user 10001:10001 --cap-drop ALL --security-opt no-new-privileges --read-only \
  --tmpfs /tmp:exec,mode=1777,size=512m -w /tmp \
  -v "$out/bin:/bin-rsi:ro" -v "$out/tests:/tests:ro" \
  --entrypoint /bin/bash "$image" -s <<'RUN'
set -euo pipefail
export PATH=/bin-rsi:$PATH
for bin in /bin-rsi/*; do "$bin" --version; done
for suite in /tests/*; do
  echo "=== ${suite##*/} ==="
  "$suite" --test-threads=2
done
cat > server.toml <<EOF
listen="127.0.0.1:9180"
interval_secs=2
EOF
for i in 1 2 3 4; do
cat >> server.toml <<EOF
[[nodes]]
name="node-$i"
url="http://127.0.0.1:917$i"
EOF
cat > agent$i.toml <<EOF
[agent]
data_dir="/tmp/data$i"
[control]
enabled=true
listen="127.0.0.1:917$i"
[collect]
interval="1s"
[[service]]
name="demo"
command="/bin/sleep"
args=["300"]
[service.restart]
startup_grace="1s"
min_uptime="1s"
stop_grace="2s"
EOF
monitor-agent --config agent$i.toml > agent$i.log 2>&1 &
if [ "$i" = 1 ]; then ap=$!; fi
done
monitor-server --config server.toml >server.log 2>&1 &
trap 'tail -4 server.log; tail -4 agent1.log' ERR
sleep 5
fleet(){ curl -fsS http://127.0.0.1:9180/v1/nodes | grep -o '"state":"online"' | wc -l; }
test "$(fleet)" -eq 4
echo "4/4 online"
ctl(){ monitorctl --url http://127.0.0.1:9171 "$@"; }
id=0123456789abcdef
ctl restart demo --operation-id "$id" --wait 20
ctl operation "$id" | grep -q completed
kill -TERM "$ap"; wait "$ap" || test $? = 130
sleep 4
test "$(fleet)" -eq 3
echo "3/4 after stop"
monitor-agent --config agent1.toml >>agent1.log 2>&1 &
sleep 5
ctl operation "$id" | grep -q completed
test "$(fleet)" -eq 4
echo "4/4 recovered; persisted receipt"
curl -fsS http://127.0.0.1:9171/metrics?format=prometheus | grep service_watch_alerts_oldest_age_secs
curl -fsS http://127.0.0.1:9180/v1/nodes/node-1/history | grep -q secs_since_epoch
for i in {1..30}; do test "$(fleet)" -eq 4; curl -fsS http://127.0.0.1:9171/ready >/dev/null; sleep 1; done
echo "30 stability checks OK"
RUN
