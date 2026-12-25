#!/usr/bin/env bash
# Reproduce the monitoring gates without requiring PostgreSQL for local development.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"
case "${1:-test}" in
  bench)
    cargo test --release --locked -p monitor-core --lib metrics_history::tests::compare_jsonl_encoding -- --exact --ignored --nocapture
    ;;
  test)
    cargo fmt --all --check
    cargo run --locked -p monitor-agent --bin monitor-agent -- --check-config config/agent.observe.toml
    cargo run --locked -p monitor-agent --bin monitor-server --features server -- --config config/server.example.toml --check-config
    features=collect-deep-hardware,monitor-agent/desktop,monitor-agent/postgres,monitor-agent/updater
    cargo clippy --locked --workspace --all-targets --features "$features" -- -D warnings
    cargo test --locked --workspace --features "$features"
    if [[ -n ${SW_TEST_PG:-} ]]; then
      cargo test --locked --workspace --features "$features" server::postgres::tests -- --ignored
    else
      echo "PostgreSQL integration skipped. Set SW_TEST_PG to a disposable loopback database."
    fi
    if [[ -n ${SW_BACKUP_PG:-} && -n ${SW_RESTORE_PG:-} ]]; then
      cargo test --locked -p monitor-core --features postgres --lib archive_migration_restore_and_scoped_retention -- --ignored
    else
      echo "Archive restore skipped. Set SW_BACKUP_PG and SW_RESTORE_PG to separate empty disposable databases."
    fi
    ;;
  *) echo "Usage: $0 [test|bench]" >&2; exit 2 ;;
esac
