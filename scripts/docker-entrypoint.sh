#!/bin/bash
set -e

# ── ZeroClaw Docker Entrypoint ──
# Initializes named volumes from image snapshot on first run.
# This preserves agent-installed packages (apt/pip/npm) across container restarts.

init_volume() {
    local src="$1"
    local marker="$src/.zeroclaw-initialized"
    
    if [ ! -f "$marker" ]; then
        if [ -d "/image-base$src" ]; then
            echo "[entrypoint] Initializing $src from image snapshot..."
            cp -a "/image-base$src/." "$src/" 2>/dev/null || true
        fi
        touch "$marker"
    fi
}

# Initialize package manager directories from image snapshot
init_volume /var/lib/dpkg
init_volume /var/cache/apt
init_volume /var/lib/apt/lists
init_volume /usr/local/lib/python3.13
init_volume /usr/local/lib/node_modules
init_volume /usr/local/bin

exec "$@"
