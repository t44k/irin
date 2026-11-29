# lebedia

A small Wayland compositor built on [smithay](https://github.com/Smithay/smithay), centred on a
Stage Manager-style layout (the *command center*). Windows live in **sets**: the staged set is
tiled on the stage (dwindle, with tab groups), and every set has a live, cover-flow tilted
preview in a strip on the left that always ends with an empty set. lebedia draws its own small
shell: **lebmenu** (clock, CPU, wifi, battery above the strip), **leblaunch** (the app
launcher), a lock screen and the wallpaper. Shells such as
[noctalia](https://github.com/noctalia-dev/noctalia) still work through the usual protocols.

## Status

| Area | State |
|---|---|
| Sets on the stage: dwindle tiling, tab groups with tab bars, the always-visible strip of composed set previews with an empty slot, click to stage a set or a window | done, unit-tested, verified visually (headless) |
| lebmenu, leblaunch, wallpaper, built-in lock screen, volume/brightness in lebmenu | done; lock screen PAM check to be confirmed on hardware |
| Workspaces, scratchpad and other special workspaces, floating windows, fullscreen, maximize | done |
| Protocols for shells: layer-shell, ext-workspace, wlr-foreign-toplevel, session lock, idle, clipboard, gamma (night light), output management, screenshots (ext-image-copy-capture) | done, checked against noctalia 5.4 |
| Rounded corners and borders, animations (window moves, strip↔stage morphs, slot moves, workspace and scratchpad slides) | done |
| DRM/KMS backend (libseat, udev hotplug, libinput, direct scanout, hardware cursor, VT switching) | runs on hardware |
| XWayland | through `xwayland-satellite` when installed |
| More tiling algorithms (master, columns), notifications | planned |

## Build and run

```sh
cargo build --release
./target/release/lebedia --backend winit       # nested in another session (Mod = Alt)
./scripts/run-tty.sh                           # from a text console (Ctrl+Alt+F2)
./scripts/install.sh                           # ~/.local/bin + portal config; prints the session-file step
```

`lebedia --backend headless` renders offscreen on the GPU's render node for testing; capture it
with `WAYLAND_DISPLAY=<socket> grim`.

For X11 apps install `xwayland-satellite`; for screen sharing install `xdg-desktop-portal-wlr`.

## Configuration

`~/.config/lebedia/config.toml`, written from [`resources/default-config.toml`](resources/default-config.toml)
on first start. Changes apply on save; `lebedia validate` checks a file. Binds take an action
string or `{ action, repeat, locked }`, and `Mod` stands for `general.mod`.

Actions:
- **Sets:** `stage <cycle-next|cycle-prev|toggle-last|select N>` (N past the end picks the empty
  set), `move-to-set <N|next|prev|new> [silent]`, `set-move <up|down>`.
- **Tiles of the staged set:** `focus <dir|next|prev>` (past the edge, focus moves to the next
  output), `move <dir>` (swap), `resize <dir> [px]`, `toggle-split`, `layout <name>`.
- **Tab groups:** `group <toggle|pop|next|prev|add <dir>>`; new windows join a focused group.
- **Shell:** `launcher [toggle|open|close|type <text>]`, `lock`, `volume <up|down> [step]`,
  `volume mute`, `mic-mute`, `brightness <up|down> [step]`.
- **Windows and workspaces:** `spawn <cmd>`, `close`, `quit`, `reload`, `fullscreen`,
  `maximize`, `toggle-floating`, `workspace <n|next|prev|back>`, `move-to-workspace <n> [silent]`,
  `toggle-special [name]`, `move-to-special [name]`, `focus-output <dir|next|name>`,
  `move-to-output <…>`, `send-shortcut <copy|cut|paste>`, `dpms <on|off|toggle>`.

The default binds: Mod+Space launcher, Mod+Shift+L lock, Mod+Up/Down walk the strip,
Mod+Shift+J back to the last set, Mod+1–9 stage a set (Shift moves the window there, Alt moves
and follows), Mod+N moves the window to a new set, Mod+Left/Right focus and Mod+Shift+arrows
swap tiles, Mod+Ctrl+arrows resize, Mod+J toggles the split, Mod+G groups and Mod+Ctrl+G pops a
tab, Mod+Tab or Mod+Alt+Left/Right switch tabs, Mod+Ctrl+1–9 switch workspaces, and the media
keys change volume and brightness.

`send-shortcut` sends Ctrl+key (Ctrl+Shift+key to the apps listed in `clipboard.terminals`),
which gives macOS-style Mod+C/X/V everywhere.

## IPC

```sh
lebedia msg stage cycle-next          # any action
lebedia msg windows                   # or workspaces, outputs, focused, version
lebedia msg event-stream              # one JSON line per state change
```

The socket is `$XDG_RUNTIME_DIR/lebedia.$WAYLAND_DISPLAY.sock` (`$LEBEDIA_SOCKET` in children).
`event-stream` plus `lebedia msg workspace N` replace the Hyprland socket for bar widgets.

## How it's built

- `src/layout/set.rs`: sets, tiles (tabs) and the strip with its trailing empty set;
  `src/layout/tiling.rs`: the `Tiling` trait and dwindle.
- `src/layout/stage.rs`: a port of the hypr-stage plugin's `stripLayout()` (one slot per set).
- `src/layout/tilt.rs`: its perspective math, inverted per pixel; the same math drives the
  plane shader (`src/render/shaders.rs`) that draws each window into its part of a tilted slot,
  and click hit-testing.
- `src/wm/`: windows, workspaces, outputs, set actions and the redraw state machine.
- `src/render/`: element collection, thumbnails (offscreen copies with mipmaps, re-rendered
  only on commit and at most `thumbnail_fps`), rounded clipping, borders, animations, the
  wallpaper.
- `src/ui/`: cairo/pango drawing into textures that redraw only when their content changes:
  tab bars, lebmenu (status read on a worker thread), leblaunch (`.desktop` index, icon themes,
  fuzzy ranking), the lock screen (PAM on a worker thread) and the media actions.
- `src/protocols/`: ext-workspace, wlr-foreign-toplevel, wlr-gamma-control and
  wlr-output-management servers.
- `src/backend/`: DRM (`udev.rs`), nested (`winit.rs`) and headless backends.

Frame pacing follows niri's approach:
- **Redraw coalescing:** a per-output redraw state machine renders at most once per event-loop
  iteration and once per refresh cycle.
- **Frame clock:** animations are sampled at the predicted presentation time.
- **No idle frames:** when nothing changed, nothing is submitted; an estimated-vblank timer paces
  frame callbacks instead.
- **Callback throttling:** each surface gets at most one frame callback per cycle, and invisible
  ones get none.

The DRM and nested backend setup is adapted from smithay's MIT-licensed `anvil` example.
