# NatroMacro-Linux

Natro Macro for Bee Swarm Simulator, rewritten in Rust to run natively on Linux. It ships as one
self-contained binary (`natro`) with every image, path and pattern built in.

- **Finds Roblox by itself.** It attaches to a running Roblox client, whether that is
  [Sober](https://sober.vinegarhq.org), Wine/Vinegar `RobloxPlayerBeta.exe` or any other
  `roblox://` handler. If no client is running, it launches Bee Swarm Simulator, waits for the game
  to load, claims a hive and starts gathering.
- **Runs on many Linux desktops.** X11 works, and so do XWayland windows under GNOME, KDE and the
  other Wayland desktops. Hyprland and Sway also work with native Wayland windows, through
  compositor IPC plus `wlr-screencopy`.
- **Upstream paths and patterns work unchanged.** A built-in AutoHotkey v2 interpreter runs all 91
  upstream `paths/*.ahk` and all 12 `patterns/*.ahk` files as they are. Custom Natro patterns
  work too: drop them in `~/.config/natro-linux/patterns/`.
- **Keeps itself running.** It reconnects to your private server (or fallback servers, or a public
  server), restarts frozen games, and gives F1/F2/F3 hotkeys on every desktop. A systemd user
  service is included, so it can start when you log in.

## Quick start

```bash
# build (Rust 1.80+). No system libraries are needed.
cargo build --release
sudo install -m755 target/release/natro /usr/local/bin/natro

natro setup          # prints the udev/group commands for uinput + hotkeys (or: natro setup --apply)
natro init           # writes ~/.config/natro-linux/config.toml
$EDITOR ~/.config/natro-linux/config.toml   # hive slot, movespeed, fields, private server
natro doctor         # checks your session, the Roblox window, capture and input
natro run            # attach or launch, then macro. F1 start / F2 pause / F3 stop
```

Optional: `natro service` runs the macro on every login. `natro pause` and `natro stop` can be
bound to any desktop shortcut.

## Desktop support

| Session | Window + capture | Input |
|---|---|---|
| X11 (any WM/DE) | X11 (x11rb) | XTest, no permissions needed |
| GNOME / KDE / other Wayland, Roblox under **XWayland** | X11 via XWayland | XTest, or uinput |
| Hyprland, native Wayland Roblox | Hyprland IPC + wlr-screencopy | uinput |
| Sway / other wlroots, native Wayland Roblox | i3-ipc + wlr-screencopy | uinput |
| GNOME / KDE, **native Wayland** Roblox | not possible: these compositors expose no window geometry or capture API to normal clients | – |

On GNOME or KDE Wayland, run Sober under XWayland:

```bash
flatpak override --user --nosocket=wayland --socket=x11 org.vinegarhq.Sober
```

Wine-based clients already run under XWayland.

`natro doctor` shows which backend found the window and whether capture works.

## Configuration

`natro init` writes the full file. A `[[gather]]` entry only needs `field`. Everything else falls
back to upstream Natro's per-field defaults for that field (pattern, size, sprinkler spot,
camera turns and so on).

```toml
[settings]
hive_slot = 6
move_speed = 28.0          # exact in-game movespeed without temporary buffs
move_method = "Cannon"     # or "Walk"
sprinkler = "Supreme"
convert_balloon = "Gather"

[reconnect]
private_server = "https://www.roblox.com/games/1537690962/...?privateServerLinkCode=..."
launcher = "auto"          # auto = Sober flatpak if installed, else xdg-open; or "cmd {url}"

[[gather]]
field = "Pine Tree"

[[gather]]
field = "Rose"
pattern = "Squares"
minutes = 15
bag_percent = 90
```

Keys use upstream scancode names (`sc011` = W, and so on), so a non-QWERTY layout works the same way it
does on Windows.

## What is ported

| Upstream feature | Status |
|---|---|
| Gather loop: reset, travel, sprinklers (all types), patterns, bag/time limits, inactive-honey detection, walk/reset return | ✅ |
| Movespeed correction: reads haste, coconut haste, Haste+, bear morph, oil and smoothie from the buff bar | ✅ |
| Convert at hive + balloon (Always/Every/Gather) | ✅ |
| Field drift compensation (saturator tracking) | ✅ |
| Reset / hive confirmation / spawn detection / camera alignment | ✅ |
| Disconnect detection, reconnect via private/fallback/public server, hive claiming (ToSlot/Detect) | ✅ |
| All 91 paths and 12 patterns (built-in AHK interpreter) | ✅ |
| Micro-converter at full bag | ✅ |
| Collectibles, boosters, quests, planters, bug runs, Mondo, Vicious Bee, Beesmas, memory match, stickers | ⏳ not yet. The paths and images are already included. |
| GUI, Discord webhooks, StatMonitor | ⏳ not yet |
| Shift-lock gathering | ⏳ ignored (logged) |

## How it works

```
src/
  vision.rs       Gdip_ImageSearch-compatible search; all 849 upstream bitmaps embedded
  platform/       x11.rs (window, GetImage, XTest), wayland.rs (Hyprland/Sway IPC + screencopy),
                  input.rs (uinput keyboard + absolute pointer), hotkeys.rs (evdev F1-F3, signals)
  ahk/            lexer, parser, interpreter for the AHK v2 subset used by paths/patterns
  game/           mod.rs (window/input/pause plumbing, main loop), movement.rs (Walk.ahk),
                  hive.rs (reset, convert, backpack, claim), gather.rs (GoGather), roblox.rs (launch/reconnect)
tools/import_upstream.py   re-imports bitmaps/paths/patterns from an upstream checkout
```

## Testing

```bash
cargo test                 # interpreter runs every upstream path/pattern, image search, config, keys
tests/e2e_x11.sh           # Xvfb + fake Roblox window: discovery, capture, UI offset, XTest, walking
tests/e2e_sway.sh          # headless Sway: i3-ipc discovery + wlr-screencopy capture
```

## License

AGPL-3.0. This project is based on [Natro Macro](https://github.com/NatroTeam/NatroMacro) by
NatroTeam (GPL-3.0). The bitmaps in `assets/`, `paths/` and `patterns/` are imported from upstream
and keep their original license and credits.
