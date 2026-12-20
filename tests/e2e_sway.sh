#!/usr/bin/env bash
# End-to-end check of the native Wayland path on a headless Sway:
# i3-ipc window discovery + wlr-screencopy capture of a "Roblox" window.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q --bin natro
BIN=$PWD/target/debug/natro
export XDG_RUNTIME_DIR=$(mktemp -d); chmod 700 "$XDG_RUNTIME_DIR"
unset DISPLAY
cat > "$XDG_RUNTIME_DIR/sway.conf" <<'CONF'
xwayland disable
output HEADLESS-1 resolution 1280x720 bg #4a90d9 solid_color
default_border none
CONF
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c "$XDG_RUNTIME_DIR/sway.conf" >"$XDG_RUNTIME_DIR/sway.log" 2>&1 &
SWAY=$!
trap 'kill $SWAY 2>/dev/null || true' EXIT
for _ in $(seq 50); do ls "$XDG_RUNTIME_DIR"/sway-ipc.* >/dev/null 2>&1 && break; sleep 0.1; done
export SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*)
export WAYLAND_DISPLAY=$(ls "$XDG_RUNTIME_DIR" | grep -E '^wayland-[0-9]+$' | head -1)
foot --app-id=sober --title=Roblox sleep 60 >/dev/null 2>&1 &
sleep 1.5
$BIN doctor | tee "$XDG_RUNTIME_DIR/doctor.txt"
grep -q "roblox:    FOUND" "$XDG_RUNTIME_DIR/doctor.txt"
grep -q "capture:   OK" "$XDG_RUNTIME_DIR/doctor.txt"
$BIN screenshot "$XDG_RUNTIME_DIR/shot.png"
echo "SWAY E2E OK"
