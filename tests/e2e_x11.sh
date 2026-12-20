#!/usr/bin/env bash
# End-to-end check of the X11 backend against a fake Roblox window under Xvfb:
# window discovery, client-area capture, BSS UI offset + backpack detection,
# XTest key delivery and the AHK path interpreter driving real input.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q --example fake_roblox --bin natro
BIN=target/debug/natro
TMP=$(mktemp -d)
export DISPLAY=:93
Xvfb :93 -screen 0 1600x900x24 >/dev/null 2>&1 &
XVFB=$!
trap 'kill $XVFB $FAKE 2>/dev/null || true; rm -rf "$TMP"' EXIT
sleep 1
target/debug/examples/fake_roblox > "$TMP/fake.log" &
FAKE=$!
for _ in $(seq 50); do grep -q READY "$TMP/fake.log" && break; sleep 0.1; done
sleep 0.5

echo "== doctor"
$BIN doctor | tee "$TMP/doctor.txt"
grep -q "roblox:    FOUND" "$TMP/doctor.txt"
grep -q "capture:   OK$" "$TMP/doctor.txt"
grep -q "offset y = 30" "$TMP/doctor.txt"

echo "== screenshot"
$BIN screenshot "$TMP/shot.png"
test -s "$TMP/shot.png"

echo "== XTest key delivery through the AHK interpreter"
cat > "$TMP/keys.ahk" <<'AHK'
send "{" FwdKey " down}"
HyperSleep(50)
send "{" FwdKey " up}{" RotLeft " 2}"
nm_Walk(0.1, LeftKey, BackKey)
AHK
cat > "$TMP/cfg.toml" <<'TOML'
[settings]
movespeed_correction = false
[platform]
hotkeys = false
input = "xtest"
TOML
$BIN -c "$TMP/cfg.toml" test-path "$TMP/keys.ahk"
sleep 0.5
grep KEY "$TMP/fake.log" | tr '\n' ' '; echo
# w=17 down/up, ','=51 tapped twice, a=30 + s=31 held together
for want in "KEY down 17" "KEY up 17" "KEY down 51" "KEY down 30" "KEY down 31" "KEY up 30" "KEY up 31"; do
  grep -q "$want" "$TMP/fake.log" || { echo "missing: $want"; exit 1; }
done
test "$(grep -c 'KEY down 51' "$TMP/fake.log")" -eq 2

echo "== movespeed-corrected walk (buff bar capture every frame)"
cat > "$TMP/walk.ahk" <<'AHK'
nm_Walk(2, FwdKey)
AHK
sed -i 's/movespeed_correction = false/movespeed_correction = true\nmove_speed = 28/' "$TMP/cfg.toml"
start=$(date +%s%N)
$BIN -c "$TMP/cfg.toml" test-path "$TMP/walk.ahk"
ms=$(( ($(date +%s%N) - start) / 1000000 ))
echo "2 tiles at 28 speed took ${ms}ms (ideal ~268ms + startup)"
test "$ms" -lt 3000
echo "E2E OK"
