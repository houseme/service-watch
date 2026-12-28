# service-watch

Cross-platform service and hardware monitoring tool built with Rust 2024. Core logic lives in `monitor-core`; `monitor-agent` runs the scheduling loop and the control plane; `monitorctl` provides the query and operations CLI.

- [Host and service history](docs/FLEET.md#主机资源与服务历史) covers CPU, load, available memory, swap, disk and network rates, temperature, service health and recovery counters. Current snapshots include per-core and per-device readings.
- HTTP, TCP, process-metrics and process-liveness checks, with incident deduplication, escalation, recovery notification, flap suppression and webhook retries.
- supervise-style process recovery: consecutive confirmations, startup grace, backoff, sliding restart budget, Fatal latch and dependency startup ordering.
- Control plane hardened for remote use: optional Bearer token, HTTPS and mTLS client certificates. Target-level alert silencing, recurring maintenance windows, journal tail query, effective-config view, webhook HMAC signing, custom delivery headers, JSONL metrics-history persistence, read-only web status page with history sparklines, Prometheus exposition, terminal watch, and hot reload of the target topology.
- Optional `collect-deep-hardware` deep collection providing Linux hwmon and macOS AppleSMC fan and voltage readings.

## TLS and mutual authentication

The Agent, Fleet Server and Updater can serve HTTPS and require client certificates. Configure private trust anchors and client identities separately for each destination. See the [TLS deployment guide](docs/TLS.md) for `monitorctl --ca-cert`, desktop, signed heartbeats, PostgreSQL, probes, webhooks and Docker.

## Local diagnostics

Track per-process RSS peaks and recent changes, including direct Windows command-shell children. Optional `[collect.memory_threshold_mib]` limits capture evidence in the local journal without triggering recovery.

Use [agent.observe.toml](config/agent.observe.toml) to collect local history without supervising services. The [diagnostic guide](docs/DIAGNOSTICS.md) covers Linux, macOS, Windows, Docker, stale data, network errors and process exit evidence. Configure Server pull concurrency with `max_concurrent_polls` (default 32).

**Windows quick start** — Extract the Windows Agent or unified ZIP into a writable directory and double-click [start-service.cmd](docs/deploy/windows/start-service.cmd). It starts the registered `service-watch` service if present. Otherwise it runs the Agent in the foreground with `config.toml` or, on a fresh install, the local observation profile. Open [the Agent dashboard](http://127.0.0.1:9170/ui) and use Ctrl+C to stop the foreground Agent. See [Windows deployment](docs/DEPLOY-WINDOWS.md) for automatic startup.

## Docker

Use `./docker-deploy.sh both-ui` for both browser views on loopback. Open the [Agent](http://127.0.0.1:9170/ui) with `SW_AGENT_TOKEN` and the [Server](http://127.0.0.1:9180/) with `SW_VIEW_TOKEN`.

Run `./docker-deploy.sh server` for the standalone dashboard, `./docker-deploy.sh agent` for the standalone Agent or `./docker-deploy.sh both` for a local pair. The first run creates separate credentials in `.env`. See the [Docker guide](docs/DOCKER.md).

## Quick start

```bash
cargo build --release -p monitor-agent -p monitorctl
./target/release/monitor-agent --check-config config/config.example.toml
./target/release/monitor-agent --dump-snapshot
```

Create `service-watch.toml` and replace `command` with the actual executable path:

```toml
[agent]
data_dir = "./data"

[[service]]
name = "my-app"
command = "/usr/local/bin/my-app"

[[check]]
name = "my-app"
kind = "http"
url = "http://127.0.0.1:8080/healthz"
interval = "10s"
timeout = "5s"
```

HTTP and TCP checks alert by default. Set `recover_service = "my-app"` explicitly to feed a supervised service. For process checks prefer `process = "service:my-app"` or `process = "watch:my-app"`. Ambiguous names fail validation. `pid:N` and Windows Private Bytes checks only alert. Preview bindings with `monitor-agent --check-config FILE`. The full configuration covers webhooks, dependencies, restart policies and attach targets — adjust the paths in the example to your machine. [Full configuration reference](config/config.example.toml)

```bash
./target/release/monitor-agent --config service-watch.toml

# in another terminal
./target/release/monitorctl status
./target/release/monitorctl watch --interval 2
./target/release/monitorctl metrics --prom
./target/release/monitorctl journal --target my-app --type process_exit --json
./target/release/monitorctl restart my-app
./target/release/monitorctl reset my-app
```

Open the [local status page](http://127.0.0.1:9170/) in a browser. A Fatal target requires handling the fault first and then a `reset`. `restart`, `check` and `reset` returning 202 means the command was queued; verify the outcome via `status` and the journal.

Use `monitorctl restart my-app --wait 60` to wait for a replacement instance. Inspect the returned operation ID with `monitorctl operation ID`. An unknown result requires a status check before any retry. See [operations and offline recovery](docs/OPERATIONS.md).

Manual restarts wait for termination and start the replacement as soon as dependencies allow.
Manual and cascading stops do not charge the automatic restart budget. A failed start still counts.
Enable `immediate_restart = true` under `[service.restart]` for a first automatic retry without backoff.
See [exit diagnostics and recovery](docs/USAGE.md#exit-diagnostics) for the evidence available after a service recovers.

## Deployment packages

Use the [pilot checklist](docs/PILOT.md) to evaluate self-service monitoring, private deployment with support, a hosted pilot or enterprise delivery. The software remains Apache-2.0. Pricing and support terms are separate from installation.

Use the [release workflow](.github/workflows/release.yml) to build a standalone Server, individual binaries or platform bundles for Linux, macOS and Windows on x86_64 and ARM64. See [packaging and verification](docs/RELEASE.md).

## Agent upgrades

The optional [monitor-updater](docs/UPDATER.md) installs Agent packages from GitHub Releases, an HTTPS manifest or a pinned URL. It checks the archive digest and restores the previous Agent if startup or readiness fails.

## Standalone fleet server

For a native read-only dashboard, build the optional [GPUI desktop viewer](docs/FLEET.md#gpui-本地桌面看板). Run `monitor-desktop` to connect to an existing local Server or start a desktop-enabled `monitor-server --desktop`. The standard headless build is unchanged.

Run only the agent for local supervision, only the server for a fleet dashboard,
or both on separate hosts. Neither process depends on the other at startup.
The default server requires no database or local agent. Signed heartbeat enrollment,
role-based operations with an audit log, version selection, upgrade adapters and
PostgreSQL history are opt-in. See [fleet operations](docs/FLEET.md).

```bash
cargo build --release -p monitor-agent --bin monitor-server --no-default-features --features server
./target/release/monitor-server --config config/server.example.toml --check-config
./target/release/monitor-server --config config/server.example.toml
```

Open [the dashboard](http://127.0.0.1:9180/). Without `--config` it starts
with an empty inventory. See the [deployment guide](docs/FLEET.md) for remote
agents, authentication, metrics and failure behavior.

Search by node name, group or IP in the web and desktop dashboards. For an exact
match, use `GET /v1/nodes?ip=192.0.2.10`. Check `state` and `last_success` before
acting on a result. Offline nodes retain their last reported addresses.
See [IP lookup and reporting limits](docs/FLEET.md#按-ip-核对节点).

Limit an account to named groups with `groups = ["east"]` under `[[users]]`. Accounts without this option retain access across the inventory. The dashboard exports group reports. A PostgreSQL-enabled Server can produce provisional monthly usage locally with `--config server.toml --usage-group east --usage-month 2026-11`. See [scope and reporting](docs/FLEET.md#运营报告与用量核对).

## Scope & boundaries

- Attach targets are monitored only. Supervised child processes survive agent exit; after a restart the agent reconciles orphans from journal identities plus fresh collection evidence.
- `SIGHUP` and `POST /v1/reload` apply check, service and watch topology changes; the other config sections require a restart. Redefining a service waits for the old instance to be reaped before starting the new one.
- JSON metrics at `/metrics`, Prometheus format via `?format=prometheus`, history at `/metrics/history?range=300`. The `[metrics]` periodic push is implemented: with `enabled = true` and a `url` configured, a MetricsReport JSON is POSTed every `interval` (single attempt, failures overwritten next round, consecutive-failure edges write a journal audit).
- Webhook failure events are written to a spool; replayed records are deleted on confirmed success and expire after 7 days. In-memory events not yet flushed before a force kill still have a loss window.
- The control plane listens on loopback by default; the HTTP interface relies on the local trust boundary. For remote use, stack the trust layers: optional `[control] token` (Bearer on every endpoint except `GET /health` and the static `GET /ui` login page; monitorctl `--token` / `SERVICE_WATCH_TOKEN`), `[control] tls_cert/tls_key` (HTTPS) and `[control] client_ca_cert` (mTLS, monitorctl `--client-cert/--client-key`). `monitorctl silence/unsilence` suppress notifications for a target (Resolve and Fatal-latch alerts always pass); `journal` tails the journal including the rotated generation; `config` shows the effective redacted view. Webhook and metrics-push deliveries can carry custom headers (`[alert] headers` + per-route overrides) and HMAC signatures (`webhook_secret`, route-level `secret`, `[metrics] secret`); metric history can be persisted as JSONL (`[metrics] history_path`, single-generation rotation).

## Platforms & optional builds

| Capability | Linux | macOS | Windows |
|---|---|---|---|
| Basic hardware & process collection | sysinfo | sysinfo | sysinfo |
| Temperature | hwmon-dependent | model-dependent | explicit degradation |
| Fans, voltage | hwmon, read-only | AppleSMC, read-only, model-dependent | explicit degradation |
| supervise recovery | process group | process group | Job Object |
| system daemon | systemd | launchd | SCM, requires `windows-service` |

```bash
cargo build --release -p monitor-agent -p monitorctl --features collect-deep-hardware
cargo run -p monitor-agent --features collect-deep-hardware -- --dump-snapshot

# Build the Windows SCM service entry point
cargo build --release -p monitor-agent --features windows-service
```

Deep collection is off by default. Missing sensors, permission denials, faults and invalid values all degrade with machine-readable reasons. Linux voltage keeps the driver-reported chip-pin semantics and converts to volts. macOS uses common SMC keys filtered by type, with a ±100 V plausible voltage range; different machines expose different sensors.

The default Windows HTTP/TLS build uses rustls with aws-lc-rs and requires NASM and CMake. Locally verified toolchain: stable rustc (1.99.1 first verified 2026-11-12, 1.100.0 re-verified 2026-11-18); treat the verification records as the source of truth. Version and platform verification results are in the review records.

## Documentation

| Document | Contents |
|---|---|
| [docs/USAGE.md](docs/USAGE.md) | Bilingual (English / 中文) usage guide: build, run, configure, operate |
| [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) | Full deployment & operations guide: configuration, three-platform installation, daily ops, upgrades and troubleshooting |
| [ROADMAP.md](ROADMAP.md) | Feature specs, acceptance criteria, progress and backlog |
| [docs/REVIEW-2026-11-12.md](docs/REVIEW-2026-11-12.md) | Multi-expert review, fix and verification records |
| [docs/REVIEW-2026-11-13.md](docs/REVIEW-2026-11-13.md) | Sixth-round review and follow-ups |
| [CHANGELOG.md](CHANGELOG.md) | Release & Unreleased change log |
| [DESIGN.md](DESIGN.md) | Configuration, ownership, state machines and platform contracts |
| [docs/RUNBOOK.md](docs/RUNBOOK.md) | Hot reload, Fatal, journal and delivery incident handling |
| [docs/deploy/](docs/deploy/README.md) | systemd, launchd, Windows deployment and performance scripts |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Development & verification commands |
| [AGENT.md](AGENT.md) | Engineering hard constraints |
| [EXECUTION.md](EXECUTION.md) | Phased execution plan |
| [BENCHMARK.md](BENCHMARK.md) | Selection rationale |

All workspace crates use Rust 2024 and Apache-2.0, and omit `rust-version` from their manifests. Safe recovery uses process identity verification, and the agent lifecycle is independent of the monitored services.

## License

[Apache-2.0](LICENSE)
