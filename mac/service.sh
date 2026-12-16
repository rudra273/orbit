#!/bin/sh
# Install, inspect, or remove the invisible macOS LaunchAgent for Orbit.
# Runs Orbit quietly in the background on login (no terminal window needed).
# Toggle Tailscale mobile access on/off anytime inside the Orbit web UI.
set -eu

label="local.orbit.server"
uid="$(id -u)"
plist="$HOME/Library/LaunchAgents/$label.plist"
cfg="$HOME/.config/orbit"
bin_dir="$cfg/bin"
launcher="$cfg/start-server.sh"
log_dir="$HOME/Library/Logs/Orbit"
repo="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"

action="${1:-}"
case "$action" in
    install|uninstall|status) ;;
    *)
        echo "Usage: $0 {install|uninstall|status}" >&2
        exit 2
        ;;
esac

if [ "$action" = status ]; then
    if launchctl print "gui/$uid/$label" >/dev/null 2>&1; then
        echo "Orbit LaunchAgent ($label) is loaded."
        if curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:8787/healthz >/dev/null 2>&1; then
            echo "Health: ok (http://127.0.0.1:8787/ui)"
        else
            echo "Health: starting or unavailable — check $log_dir/server.err.log"
        fi
    else
        echo "Orbit LaunchAgent ($label) is not installed."
    fi
    exit 0
fi

if launchctl print "gui/$uid/$label" >/dev/null 2>&1; then
    launchctl bootout "gui/$uid/$label" 2>/dev/null || true
    sleep 1
fi

if [ "$action" = uninstall ]; then
    rm -f "$plist" "$launcher"
    echo "Orbit background service stopped and removed."
    exit 0
fi

if lsof -nP -iTCP:8787 -sTCP:LISTEN >/dev/null 2>&1; then
    echo "Port 8787 is already in use by another process (stop any running 'make run' or 'make mobile' first)." >&2
    lsof -nP -iTCP:8787 -sTCP:LISTEN >&2 || true
    exit 1
fi

if [ ! -f "$repo/.env" ]; then
    echo "Missing $repo/.env. Create and configure .env first (see README.md)." >&2
    exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$repo/target}/debug"
if [ ! -x "$target_dir/orbit-server" ] || [ ! -x "$target_dir/orbit" ]; then
    echo "Build binaries first with: cargo build -p orbit-server -p orbit-cli" >&2
    exit 1
fi

install -d -m 700 "$cfg" "$bin_dir" "$log_dir" "$HOME/Library/LaunchAgents"
install -m 755 "$target_dir/orbit-server" "$bin_dir/orbit-server"
install -m 755 "$target_dir/orbit" "$bin_dir/orbit"

cat > "$launcher" <<LAUNCHER
#!/bin/sh
set -eu
export PATH="/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
cd "$repo"
set -a
. "$repo/.env"
set +a
export ORBIT_BIND="\${ORBIT_BIND:-127.0.0.1:8787}"
export ORBIT_SETUP_BIN="$bin_dir/orbit"
export ORBIT_BACKUP_COMPOSE_FILE="$repo/docker-compose.yml"
if [ -z "\${ORBIT_MAC_TOKEN_FILE:-}" ] && [ -f "$cfg/mac-token" ]; then
    export ORBIT_MAC_TOKEN_FILE="$cfg/mac-token"
fi
if [ -z "\${ORBIT_GEMMA_DIR:-}" ] && [ -d "$repo/models/embeddinggemma-2" ]; then
    export ORBIT_GEMMA_DIR="$repo/models/embeddinggemma-2"
fi
if [ "\${DATABASE_URL:-}" = "postgres://orbit:orbit-dev-only@127.0.0.1:54329/orbit" ] && command -v docker >/dev/null 2>&1; then
    docker compose -f "$repo/docker-compose.yml" up -d --wait >/dev/null 2>&1 || true
fi
exec "$bin_dir/orbit-server"
LAUNCHER
chmod 700 "$launcher"

cat > "$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key><array><string>$launcher</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>ExitTimeOut</key><integer>15</integer>
  <key>StandardOutPath</key><string>$log_dir/server.log</string>
  <key>StandardErrorPath</key><string>$log_dir/server.err.log</string>
</dict></plist>
PLIST

plutil -lint "$plist" >/dev/null
launchctl bootstrap "gui/$uid" "$plist"

for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
    if curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:8787/healthz >/dev/null 2>&1; then
        echo "Orbit background service installed and running at http://127.0.0.1:8787/ui"
        echo "Logs: $log_dir/server.log"
        exit 0
    fi
    sleep 1
done

echo "LaunchAgent loaded, but Orbit did not respond yet. Check $log_dir/server.err.log" >&2
exit 1
