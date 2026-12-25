#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

mode=${1:-server}
action=${2:-up}
scheme=http
case "$mode" in
    server) files=(-f docker-compose.yml) ;;
    agent) files=(-f docker-compose.agent.yml) ;;
    both|both-ui|multi|mtls)
        files=(-f docker-compose.yml -f docker-compose.agent.yml -f docker-compose.local.yml)
        if [[ $mode != both ]]; then files+=(-f docker-compose.ui.yml); fi
        if [[ $mode == multi ]]; then files+=(-f docker-compose.multi.yml); fi
        if [[ $mode == mtls ]]; then files+=(-f docker-compose.mtls.yml); scheme=https; fi
        ;;
    *) echo "Usage: $0 [server|agent|both|both-ui|multi|mtls] [up|down|ps|logs|config]" >&2; exit 2 ;;
esac
case "$action" in
    up|down|ps|logs|config) ;;
    *) echo "Expected up, down, ps, logs or config" >&2; exit 2 ;;
esac

docker compose version >/dev/null
if [[ ! -e .env && ( $action == up || $action == config ) ]]; then
    # Publish both credentials atomically, even under concurrent first starts.
    (
        umask 077
        tmp=$(mktemp .env.tmp.XXXXXXXX)
        trap 'rm -f -- "$tmp"' EXIT
        viewer=$(openssl rand -hex 32)
        agent=$(openssl rand -hex 32)
        printf 'SW_VIEW_TOKEN=%s\nSW_AGENT_TOKEN=%s\n' "$viewer" "$agent" > "$tmp"
        if ln "$tmp" .env 2>/dev/null; then
            echo "Created .env with separate Server and Agent credentials."
        elif [[ ! -f .env ]]; then
            echo 'Could not create .env' >&2
            exit 1
        fi
    )
fi

compose=(docker compose "${files[@]}")
case "$action" in
    up)
        "${compose[@]}" config --quiet
        "${compose[@]}" up --build -d --wait --wait-timeout 120
        if [[ $mode != agent ]]; then
            echo "Dashboard: $scheme://$("${compose[@]}" port server 9180)/"
            echo 'Sign in using SW_VIEW_TOKEN from .env.'
        fi
        if [[ $mode != server ]]; then
            service=agent
            if [[ $mode != agent ]]; then service=server; fi
            echo "Agent: $scheme://$("${compose[@]}" port "$service" 9170)/ui"
            echo 'Sign in using SW_AGENT_TOKEN from .env.'
        fi
        ;;
    config) "${compose[@]}" config --quiet ;;
    logs) "${compose[@]}" logs --tail 100 -f ;;
    *) "${compose[@]}" "$action" ;;
esac
