#!/bin/sh
set -eu
umask 077
case "${SW_AGENT_TOKEN:-}" in
  ''|*[!a-zA-Z0-9_-]*) echo 'SW_AGENT_TOKEN must contain only letters, digits, _ or -' >&2; exit 1 ;;
esac
# Docker passes the configured environment to each probe. Keep the secret
# out of the curl command line and health log.
if [ "${1:-}" = ready ]; then
    printf 'Authorization: Bearer %s\n' "$SW_AGENT_TOKEN" |
        curl --noproxy '*' --max-time 2 -fsS -o /dev/null -H @- http://127.0.0.1:9170/ready
    exit 0
fi
# Only expand the token line in the supplied [control] template.
awk '
    /^[[:space:]]*\[/ { control = ($0 ~ /^[[:space:]]*\[control\][[:space:]]*(#.*)?$/) }
    /^token = "__SW_AGENT_TOKEN__"$/ {
        if (control) {
            print "token = \"" ENVIRON["SW_AGENT_TOKEN"] "\""
            replaced++
            next
        }
    }
    { print }
    END {
        if (replaced != 1) {
            print "Expected one Agent token placeholder in [control]" > "/dev/stderr"
            exit 1
        }
    }
' /etc/service-watch/config.toml > /tmp/agent.toml
unset SW_AGENT_TOKEN
exec /usr/local/bin/monitor --config /tmp/agent.toml
