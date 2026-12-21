#!/bin/sh
set -eu
umask 077
case "${SW_AGENT_TOKEN:-}" in
  ''|*[!a-zA-Z0-9_-]*) echo 'SW_AGENT_TOKEN must contain only letters, digits, _ or -' >&2; exit 1 ;;
esac
template=/etc/service-watch/config.toml
grep -q '^token = "__SW_AGENT_TOKEN__"$' "$template" || { echo 'Agent token placeholder missing' >&2; exit 1; }
sed "s/^token = \"__SW_AGENT_TOKEN__\"$/token = \"$SW_AGENT_TOKEN\"/" "$template" > /tmp/agent.toml
unset SW_AGENT_TOKEN
exec /usr/local/bin/monitor --config /tmp/agent.toml
