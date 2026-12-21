#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

mode=${1:-server}
action=${2:-up}
case "$mode" in
    server) files=(-f docker-compose.yml) ;;
    agent) files=(-f docker-compose.agent.yml) ;;
    both) files=(-f docker-compose.yml -f docker-compose.agent.yml -f docker-compose.local.yml) ;;
    *) echo "Usage: $0 [server|agent|both] [up|down|ps|logs|config]" >&2; exit 2 ;;
esac
case "$action" in
    up|down|ps|logs|config) ;;
    *) echo "Expected up, down, ps, logs or config" >&2; exit 2 ;;
esac

docker compose version >/dev/null
if [[ ! -e .env && ( $action == up || $action == config ) ]]; then
    umask 077
    viewer=$(openssl rand -hex 32)
    agent=$(openssl rand -hex 32)
    (set -C; printf 'SW_VIEW_TOKEN=%s\nSW_AGENT_TOKEN=%s\n' "$viewer" "$agent" > .env)
    echo "Created .env with separate Server and Agent credentials."
fi

compose=(docker compose "${files[@]}")
case "$action" in
    up)
        "${compose[@]}" config --quiet
        "${compose[@]}" up --build -d --wait --wait-timeout 120
        if [[ $mode == agent ]]; then
            "${compose[@]}" port agent 9170
            echo 'Agent: use SW_AGENT_TOKEN from .env.'
        else
            echo "Dashboard: http://$("${compose[@]}" port server 9180)/"
            echo 'Sign in using SW_VIEW_TOKEN from .env.'
        fi
        ;;
    config) "${compose[@]}" config --quiet ;;
    logs) "${compose[@]}" logs --tail 100 -f ;;
    *) "${compose[@]}" "$action" ;;
esac
