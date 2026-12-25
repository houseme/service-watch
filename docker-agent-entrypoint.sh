#!/bin/sh
set -eu
umask 077
case "${SW_AGENT_TOKEN:-}" in
  ''|*[!a-zA-Z0-9_-]*) echo 'SW_AGENT_TOKEN must contain only letters, digits, _ or -' >&2; exit 1 ;;
esac
case "${SW_DEMO_PORT:-}" in
    ''|9171|9172|9173) ;;
    *) echo 'Unexpected demo port' >&2; exit 1 ;;
esac
# Docker passes the configured environment to each probe. Keep the secret
# out of the curl command line and health log.
if [ "${1:-}" = ready ]; then
    scheme=http
    set -- curl --noproxy '*' --max-time 2 -fsS -o /dev/null -H @-
    if [ "${SW_AGENT_MTLS:-}" = 1 ]; then
        scheme=https
        set -- "$@" --cacert /run/tls/ca.crt --cert /run/tls/health.crt --key /run/tls/health.key
    fi
    printf 'Authorization: Bearer %s\n' "$SW_AGENT_TOKEN" |
        "$@" "$scheme://127.0.0.1:${SW_DEMO_PORT:-9170}/ready"
    exit 0
fi
# Expand the token and optional loopback listener only in [control].
awk '
    /^[[:space:]]*\[/ { control = ($0 ~ /^[[:space:]]*\[control\][[:space:]]*(#.*)?$/) }
    /^listen = / && control && ENVIRON["SW_DEMO_PORT"] != "" {
        print "listen = \"127.0.0.1:" ENVIRON["SW_DEMO_PORT"] "\""
        listeners++
        next
    }
    /^token = "__SW_AGENT_TOKEN__"$/ {
        if (control) {
            print "token = \"" ENVIRON["SW_AGENT_TOKEN"] "\""
            replaced++
            next
        }
    }
    { print }
    END {
        if (ENVIRON["SW_DEMO_PORT"] != "" && listeners != 1) exit 1
        if (replaced != 1) {
            print "Expected one Agent token placeholder in [control]" > "/dev/stderr"
            exit 1
        }
    }
' /etc/service-watch/config.toml > /tmp/agent.toml
unset SW_AGENT_TOKEN
exec /usr/local/bin/monitor --config /tmp/agent.toml
