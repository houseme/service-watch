#!/usr/bin/env bash
# GPUI Linux backends and font rendering on the Ubuntu hosted runners.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends pkg-config libfontconfig1-dev libfreetype-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libxcb1-dev libvulkan-dev
