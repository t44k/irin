# lebedia

A small Wayland compositor built on [smithay](https://github.com/Smithay/smithay), centred on a
Stage Manager-style layout (the *command center*): the focused window sits on the stage, and
every window has a live, cover-flow tilted thumbnail in a strip on the left. It is designed to
run the [noctalia](https://github.com/noctalia-dev/noctalia) desktop shell.

## Status

| Area | State |
|---|---|
| Stage layout (strip geometry, tilt, live mipmapped thumbnails, click to stage, cycle, toggle-last, reorder) | done, unit-tested, verified visually (headless) |
| Workspaces, scratchpad and other special workspaces, floating windows, fullscreen, maximize | done |
| noctalia: layer-shell, ext-workspace, wlr-foreign-toplevel, session lock, idle, clipboard, gamma (night light), output management, screenshots (ext-image-copy-capture) | done, checked against noctalia 5.4 |
| Rounded corners and borders, animations (window moves, strip↔stage morphs, workspace and scratchpad slides) | done |
| DRM/KMS backend (libseat, udev hotplug, libinput, direct scanout, hardware cursor, VT switching) | first hardware runs |
| XWayland | through `xwayland-satellite` when installed |
| Other layouts (dwindle, master), per-workspace switching, stage sets | planned |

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

Actions: `spawn <cmd>`, `close`, `quit`, `reload`, `focus <dir|next|prev>`, `move <dir>`,
`workspace <n|next|prev|back>`, `move-to-workspace <n> [silent]`, `toggle-special [name]`,
`move-to-special [name]`, `stage <cycle-next|cycle-prev|toggle-last|select N>`, `fullscreen`,
`maximize`, `toggle-floating`, `focus-output <dir|next|name>`, `move-to-output <…>`,
`send-shortcut <copy|cut|paste>`, `dpms <on|off|toggle>`.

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

- `src/layout/stage.rs`: a port of the hypr-stage plugin's `stripLayout()`.
- `src/layout/tilt.rs`: its perspective math, inverted per pixel; the same math drives the
  thumbnail shader (`src/render/shaders.rs`) and click hit-testing.
- `src/wm/`: windows, workspaces, outputs and the redraw state machine.
- `src/render/`: element collection, thumbnails (offscreen copies with mipmaps, re-rendered
  only on commit and at most `thumbnail_fps`), rounded clipping, borders, animations.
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
