<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="resources/logo/rini-dark.png">
    <img src="resources/logo/rini-light.png" alt="rini" width="420">
  </picture>
</p>

# rini

*niri with its halves swapped*: niri scrolls windows sideways and stacks workspaces up and
down; rini swaps the two, stacking boards up and down and laying workspaces side by side. It's
its own compositor, not a fork of niri.

A small Wayland compositor built on [smithay](https://github.com/Smithay/smithay), centred on
**boards**. Windows live on boards: the current board is tiled on the **canvas** (dwindle,
with tab groups), and every board has a live, cover-flow tilted preview in the **board rail**
on the left (or the right: `[layout.rail] side`, per monitor `[[output]] rail_side`), which
always ends with an empty board. rini draws its own shell: the **menu
island** above the rail, whose widgets come from plugins (rinimenu), with a toolbar folding out
under it on hover and notification pop-ups, and the **hub** (session
buttons, power, Wi-Fi, Bluetooth, media, weather, notifications, settings); **rinilaunch** (the
app launcher); a lock screen (password or fingerprint); the wallpaper; and colors taken from
the wallpaper or the desktop's accent. Shells such as [noctalia](https://github.com/noctalia-dev/noctalia)
still work through the usual protocols.

## Status

| Area | State |
|---|---|
| Expanding a tile over its neighbours (Mod+Ctrl+Shift+arrows): its cover grows a window at a time while held (cutting off what a window reaching past it has there, halfway into one it would cover whole), or where it can't, shrinks toward that side and the windows behind take the space; the opposite arrow steps back, letting go re-tiles in one go (shrink one way and grow another to turn tiles around); any layout cut by straight lines all the way across | done, unit-tested, verified headless |
| Boards on the canvas: dwindle tiling (a window alone on the canvas goes out to the screen's edges without a border, keeping its margin on the rail's side: `[layout] smart_gaps`), tab groups with tab bars, the board rail of composed board previews with an empty board (squeezed into a thin bar with a "+" first when the rail runs out of room), click to bring up a board (with the window last focused on it; the pointer stays where it was clicked) or, on the board that's up, a window; each board remembers the windows it focused, so closing or moving one away gives the focus back to the one before; the menu island and rail full, compact (an icon per board, the clock as hour over minute with the workspace under it, as far from the screen's edge as from the windows, shown full over the canvas while hovered) or hidden (a slim strip of two islands growing out of the screen's edge over the windows, the clock and workspace, then an icon per board, on a blur of what's behind; resting on it or touching the edge shows it full; `[layout.rail] hidden_strip = false` or the Settings page for nothing at all), per output (`rail`, Mod+M), on the left or the right (`[layout.rail] side`, per output `rail_side`, or the Settings page) | done, unit-tested, verified visually (headless) |
| Alt+Tab: every window in a row over the blurred screen, by when each was last used on purpose (a click, a touch or a key typed into it, not focus that only passed by), the focused one on the left and the one before picked (older ones on to the right); Tab with Alt held goes on, letting go switches (workspace, board and tab), Escape stays; titles, icons and workspaces under live pictures, also of windows out of sight; hover, click and touch pick. Mod+Tab: every workspace as a column of its boards (pinned ones leading each), the boards up in the middle row; Up/Down slide the picked column, Left/Right/Tab pick another, letting go brings the board up. While open, no app has the keyboard | done, unit-tested, verified headless (`key`, `pointer` and `touch` test actions, a client's keyboard events traced) |
| The menu island (rinimenu): plugin widgets in two lanes, temporary widgets, the workspace indicator (resting the pointer on it, or tapping it, lists the workspaces with windows on them and the one shown, with their apps' icons; a click goes to one, a special one coming up over the workspace shown); the hub with home (session buttons with a countdown), power (profiles, battery, keep-awake, idle times), Wi-Fi, Bluetooth, media (with a mixer: which output and input are used, each device's volume and mute, through PipeWire's `wpctl`/`pw-dump`), weather (16 days from Open-Meteo: every hour in a strip scrolled sideways, and the week; a refresh button, and a failed fetch, as just after waking up, tried again after 30 s, then less often), system (CPU, GPU and memory load over the last three minutes as graphs; the GPU's from the driver's idle counters: xe, i915 or amdgpu; a click on a graph opens a flyout beside the hub with the top 20 apps behind it, grouped as `meminfo` groups them: CPU share with threads and RSS, each DRM client's render and video share and buffers, or PSS, swap, GPU buffers, USS and RSS with the RAM, zram and swap figures over them; the processes are read on a thread that exists only while a flyout shows) and settings (saved into the config) | done, verified headless (with fixtures) and against the real D-Bus services read-only; acting on hardware to be confirmed on a TTY |
| The menu island's toolbar (folds out on hover: apps, screenshot, Wi-Fi, Bluetooth, keep-awake, notifications, settings, session) then what's playing while a player is active (the album cover, the title and artist rolling when they don't fit, previous, play/pause and next; the title opens the Media page), with the tray icons in a row under it (StatusNotifierItem: rini is the watcher unless another runs; left click activates, middle is the secondary action, right opens the app's menu, drawn by rini and usable with the keys; the tooltip shows on hover) and steady widget widths | done, verified headless |
| Notifications: a server (org.freedesktop.Notifications, queued behind any other; ids that survive its restarts, the right close reasons, no signal for unknown ids), pop-ups under the menu island (a card per app, "+N more from Slack" opening the stack, progress bars, the origin), four ways to show them chosen per app with the gear on a notification or by rules on app and content (mute, temporary, normal under the bell, stationary until dismissed), opening an app reads its waiting ones, the page grouped by app with a history kept on disk without a limit (`notification-history.jsonl`, a "Keep history" switch, paging, "Clear history"), the bell and the stationary ones' icons under the clock of an icons-only island (they fold into it after their moment), do not disturb (holding stationary ones until it ends), sounds, answers typed in place (inline-reply) | done, verified headless over a private bus with notify-send and gdbus |
| Bluetooth pairing with a PIN, passkey or confirmation (our own BlueZ agent, the default one while rini's session is in front, so devices that start pairing ask here too); Wi-Fi scanning | done; pairing to be confirmed on hardware |
| Fingerprint unlock on the lock screen (fprintd) | done, verified against a stand-in fprintd; to be confirmed on hardware |
| Clipboard manager: every copy kept with the app it came from and the apps it was pasted into (saved in `~/.local/state/rini/clipboard.json`), the latest under the menu island for 5 s after a copy (`[clipboard] show_seconds`; the rail moves out of its way), Mod+B to pick an older one with the keys (with a formatted peek at it; the list floats over the rail), a Clipboard page; HTML, XML and JSON show as what they are (a page's title or text, markup indented, JSON pretty-printed) and what looks like a password, a token or a key shows as dots; rini holds the clipboard so copies outlive their apps; password-manager copies left alone | done, verified headless with wl-copy/wl-paste, Alacritty and a GTK app |
| Mod+C/X/V copy, cut and paste in any app: Ctrl+Shift+C/V in terminals (recognised by their .desktop files), Ctrl+C/X/V elsewhere | done, verified headless (Alacritty, zenity) |
| Blur behind translucent windows and bars that ask for it (ext-background-effect-v1 and KDE's org_kde_kwin_blur, e.g. kitty's `background_blur`): a smithay framebuffer effect behind the window copies what's under it on the GPU (a halving blit) and blurs it with the same dual-Kawase passes, only when what's behind changed (a terminal redrawing itself costs nothing; a recompute is under 1 ms for a 2340×1773 window); rounded like the window, in screenshots and screencasts too; `[decoration] window_blur` | done, verified headless with kitty |
| Blur behind special workspaces (dual Kawase on the GPU: the scene at a quarter of the width, the passes in one submission; about 1 ms a changed frame at 2880×1800, nothing when nothing changed; `RINI_BLUR_TIMING=<frames>` measures it) | done |
| External plugins: programs speaking JSON lines that add widgets, toolbar buttons, a hub page, a home tile and notifications (buttons in colours of their own, progress bars, updates in place for timers, answers typed in place, every event back to the plugin); installed as folders in `~/.local/share/rini/plugins`, found but off until switched on in Settings → Plugins, which shows each one's state and why one isn't running ([docs/plugins.md](docs/plugins.md); writing one: [docs/plugin-development.md](docs/plugin-development.md)) | done, unit-tested, verified headless with the examples (fans, demo, desk with a fake helper, ai-usage) |
| Theme: a Material You palette from the wallpaper (or the GTK/KDE accent, or a seed), for borders, the menu island, the launcher, tab bars and the lock screen | done |
| Power: idle lock/screen-off/sleep, keep-awake levels (with a battery level to sleep at anyway, `[idle] battery_sleep`), media and calls keeping the screen on (video) or the machine up (audio, calls; apps' D-Bus requests, idle inhibitors, PipeWire), the lid (panel off, lock), lock before sleep | done, holds verified headless; to be confirmed on hardware |
| rinilaunch, wallpaper, built-in lock screen | done; lock screen PAM check to be confirmed on hardware |
| Workspaces, the scratchboard and other special workspaces (with their own `autostart` apps, whose windows open there out of sight, and a `label` of your choosing in the workspace indicator, "~" for a console), floating windows, fullscreen, maximize | done |
| Protocols for shells: layer-shell, ext-workspace, wlr-foreign-toplevel, session lock, idle, clipboard, gamma (night light), output management, screenshots (ext-image-copy-capture) | done, checked against noctalia 5.4 |
| Rounded corners and borders, animations (window moves, rail↔canvas morphs, boards moving along the rail, workspace and scratchboard slides) | done |
| Windows by mouse: a dragged window (Mod+drag) or line between tiles follows the pointer exactly, without easing; the line between two tiles resizes both (with or without a gap: `[layout] resize_grab`), with a resize cursor, both lines where they cross; floating windows resize from just outside their edges and corners; Mod+right-drag resizes a floating window from its nearest corner or a tile by the lines beside it. Floating windows: Mod+arrows reach them (by their centres), Mod+Alt+T / Mod+Alt+Shift+T make one more or less see-through while it isn't focused (focused, it's opaque). Window rules get `opacity`, and `size` is the optimal size a window gets whenever it floats (Mod+T, dragged out) and its tile's width or height when it tiles (or when a window opens beside it); `[layout] respect_min_size` keeps tiles at least as big as their apps can get. Mod+I: the window settings view over the canvas, its rule on the left (app id and title regexes, always float, optimal size or "use the current size", opacity, pinned), every window the rule picks live on the right, saved straight into config.toml | done, unit-tested, verified headless (drags, gaps with and without, edges, opacity, focus, the view and the config it writes); the feel with a real mouse to be confirmed |
| Input: the hub's Input page for the keyboard (several layouts, added by searching xkb's list, switched with Mod+Shift+Space and shown in the menu island; Caps Lock as the Compose key for accents; key repeat delay and speed; Num Lock at the start; the backlight's level through UPower, off after a while idle and back with the next key), the mouse and the touchpad (speed, acceleration, scroll speed and natural scrolling each for up-down and sideways, left-handed, middle click, tapping, palm rejection, how to right-click, off while a mouse is plugged in) and the devices plugged in, where one with settings of its own can go back to the general ones; changes reach libinput at once. Fans (hwmon) on the System page, with a `fans` widget | done, unit-tested, verified headless (the page, layouts, the config it writes, the backlight read from UPower); libinput changes, per-axis scrolling and the backlight keys to be confirmed on hardware |
| Night light: warmer colours through each monitor's gamma table, by hand, from sunset to sunrise (worked out from the weather's place or `[night]` latitude and longitude), between two times or always, fading in and out; a warmth slider previewed live; per monitor; an app that sets colours itself (noctalia) goes first and night light comes back after it; the hub's Monitors page, a toolbar button and a home tile | done, unit-tested (sun times, schedules), verified headless (where there's no gamma table); the colours to be confirmed on hardware |
| Touchscreens: fingers go to apps as touch (wl_touch, several at once), on the monitor the touchscreen is on (`[[input.device]] output`, else the built-in panel) and turned with it; on rini's own things (rail, menu island, toolbar, hub, launcher, tab bars) and app popup menus a finger acts as the mouse, and dragging scrolls the hub and the launcher; three-finger swipes; touch can be turned off per monitor; the pointer hides while touch is used; a touch that wakes the screens is swallowed | done, verified headless with `touch` actions and a GTK app; to be confirmed on a touchscreen |
| Sharing screens and single windows (WebRTC in browsers, OBS) through xdg-desktop-portal-wlr: rini's own picker (`rini share-pick`, every screen and window as a live picture over the blurred screen, the last choice picked again when a browser asks twice); frames only when something changed, with their damage, in GPU buffers (dmabuf) without the compositor waiting on the GPU; a shared window keeps streaming out of sight, with the cursor over it, renegotiated when it's resized, held while the screen is locked; sandboxed (Flatpak) apps see none of the capture or window-list protocols and go through the portal | done, verified headless end to end (a private PipeWire, the portal and Chromium's getDisplayMedia: a screen and a hidden window, at 60 fps in dmabuf) |
| Video and games: direct scanout of fullscreen windows; dmabuf feedback offering every format the GPU reads (YUV video too), with a scanout tranche for the primary plane; explicit sync (linux-drm-syncobj), FIFO presentation and timed commits (wp_fifo, wp_commit_timing), content type; variable refresh rate off, on or on demand (`[[output]] vrr = "on-demand"`: while a fullscreen window shows, or the focused window says it's a game or a video) | done; FIFO and explicit sync verified headless with vkcube, VRR to be confirmed on hardware |
| DRM/KMS backend (libseat, udev hotplug, libinput, direct scanout, hardware cursor, VT switching) | runs on hardware |
| XWayland | through `xwayland-satellite` when installed |
| More tiling algorithms (master, columns), a polkit agent | planned |

## Requirements

rini runs on Linux with a GPU that has kernel modesetting and OpenGL ES 2 (Mesa, or a vendor
driver with GBM), on a system with a D-Bus session and system bus. Arch package names are given
in brackets.

**To build**
- Rust 1.97 or newer [`rust` or `rustup`].
- clang, for the PAM bindings [`clang`].
- pkg-config [`pkgconf`].
- The development files of the libraries below (Arch's packages include them).

**Libraries it links against** (needed to run it too)
- **Input:** libinput [`libinput`] for keyboards, mice and touchpads; libudev [`systemd-libs`]
  for hotplug.
- **The seat:** libseat [`seatd`], through systemd-logind, or the seatd daemon on a system
  without systemd.
- **The display:** Mesa's GBM and libdrm [`mesa`, `libdrm`], EGL and GLES2 [`libglvnd` and your
  GPU's driver], and libdisplay-info [`libdisplay-info`].
- **Keyboard layouts:** libxkbcommon [`libxkbcommon`].
- **The shell's text and drawing:** Pango, Cairo and GLib [`pango`, `cairo`, `glib2`].
- **The lock screen's password:** PAM [`pam`], through the `login` service unless
  `[lock] pam_service` says otherwise.

**Fonts and themes** (the defaults)
- Noto Sans [`noto-fonts`]: `[ui] font`.
- MesloLGL Nerd Font Propo [`ttf-meslo-nerd`]: `[ui] icon_font`. The shell's icons come from it,
  and any Nerd Font works.
- Breeze Dark [`breeze-icons`]: `[ui] icon_theme`.
- A cursor theme such as Adwaita [`adwaita-cursors`]: `[general] cursor_theme`.

**Optional:** each program adds a part of the shell, and without it that part is off.

| Program | Arch package | For |
|---|---|---|
| PipeWire and WirePlumber (`wpctl`, `pw-dump`) | `pipewire`, `wireplumber` | volume, microphone, audio devices; staying awake for media and calls |
| brightnessctl | `brightnessctl` | screen brightness |
| grim and slurp | `grim`, `slurp` | screenshots (with an editor such as `swappy` for `screenshot … edit`) |
| xwayland-satellite | `xwayland-satellite` | X11 apps |
| xdg-desktop-portal, xdg-desktop-portal-wlr 0.8 or newer | `xdg-desktop-portal`, `xdg-desktop-portal-wlr` | screen and window sharing (`xdg-desktop-portal-gtk` adds file pickers) |
| UPower | `upower` | the battery, the keyboard backlight |
| power-profiles-daemon | `power-profiles-daemon` | power profiles |
| NetworkManager | `networkmanager` | the Wi-Fi page and widget (`iw` [`iw`] gives the signal without it) |
| BlueZ | `bluez` | Bluetooth |
| fprintd | `fprintd` | fingerprint unlock |
| curl | `curl` | the weather, album covers from the web |
| notify-send | `libnotify` | the notification after a screenshot |
| gsettings | `glib2` | following the desktop's dark or light setting |
| Python 3 | `python` | the example plugins |
| uwsm | `uwsm` | the uwsm-managed session |

Everything at once on Arch or CachyOS:

```sh
sudo pacman -S --needed rust clang pkgconf libinput seatd mesa libdrm libdisplay-info libxkbcommon \
    pango cairo glib2 pam noto-fonts ttf-meslo-nerd breeze-icons adwaita-cursors \
    pipewire wireplumber brightnessctl grim slurp xwayland-satellite xdg-desktop-portal \
    xdg-desktop-portal-wlr upower power-profiles-daemon networkmanager bluez fprintd curl libnotify python
```

`scripts/install.sh` lists the optional programs it doesn't find.

## Build and run

```sh
cargo build --release
./target/release/rini --backend winit       # nested in another session (Mod = Alt)
./scripts/run-tty.sh                           # from a text console (Ctrl+Alt+F2)
./scripts/install.sh                           # ~/.local/bin + portal config; prints the session-file step
```

`rini --backend headless` renders offscreen on the GPU's render node for testing; capture it
with `WAYLAND_DISPLAY=<socket> grim`.

For X11 apps install `xwayland-satellite`. For screen and window sharing install
`xdg-desktop-portal-wlr` (0.8 or newer); `scripts/install.sh` sets it to use rini's picker
(`~/.config/xdg-desktop-portal-wlr/rini`) and maps the portal's screencasts and screenshots to it
(`~/.config/xdg-desktop-portal/rini-portals.conf`). Restart the portals after installing:
`systemctl --user restart xdg-desktop-portal xdg-desktop-portal-wlr`.

## Configuration

`~/.config/rini/config.toml`, written from [`resources/default-config.toml`](resources/default-config.toml)
on first start. Changes apply on save; `rini validate` checks a file. Binds take an action
string or `{ action, repeat, locked }`, and `Mod` stands for `general.mod`.

Actions:
- **Boards:** `board <next|prev|toggle-last|select N|new|pin|unpin|toggle-pin>` (N past the end
  picks the empty board; N counts pinned boards first; `new`: a blank board right after the
  current one, brought up, gone again once it's left empty), `move-to-board <N|next|prev|new> [silent]` (`new`: a new board right after the current one),
  `move-or-board <up|down>` (the tile swapped that way; past the board's edge the window goes to
  the board above or below), `board-move <up|down>` (Mod+Shift+PgUp/PgDn; a pinned board moves among
  the pinned ones), `workspace-move <prev|next>` (the workspace swaps numbers
  with the one there, its windows and boards staying). The old names
  (`stage`, `move-to-set`, `set-move`, `focus-or-set`, `menu`, `toggle-special`) still work.
- **Swipes:** three fingers on a touchpad or a touchscreen walk the boards (up: the next one,
  down: the previous one) and the workspaces (left: the next one, right: the previous one). The
  workspaces slide sideways and the boards scroll up and down on the canvas under the fingers
  (a screen's width or height to one on a touchscreen, 300 of libinput's units on a touchpad),
  stay where they are while the fingers rest, and when they lift go on to the next one if the
  swipe got past halfway, counting the speed it had (a flick goes on), or back otherwise; there's
  no workspace before the first, so that way only gives a little. `[[gesture]]` entries (`fingers`, `direction`: left, right, up,
  down, horizontal or vertical, `action`) add others; any for three fingers replaces the built-in
  ones, and `action = "none"` leaves that many fingers to the apps. On a touchscreen the fingers
  have to come down together (within 0.3 s), and what they had started in an app is cancelled.
- **Tiles of the current board:** `focus <dir|next|prev>` (past the edge, focus moves to the next
  output), `focus-or-board <up|down>` (past the edge, the board above or below, with the window
  it last had focused; one that had none is entered at the tile nearest that edge), `move <dir>` (swap), `resize <dir> [px]` (moves the edge facing `dir`, or at the
  canvas's edge the one behind it; a tile with no other tile in its row or column shrinks and
  leaves empty space, which the next window opened beside it fills, and which a window pinned
  from there leaves free on every board; a floating window's edges move within the work area),
  `toggle-split`, `layout <name>`, `place <dir|clear>` (where the next window opens next to
  the focused tile: on that side, halving it; the same side again toggles to sharing the
  space equally with the neighbour that way; `clear` goes back to the automatic split; `show`
  and `hide` keep the indicator of that spot up without holding the modifiers),
  `expand <dir|commit|cancel>` (the focused tile over its neighbours: while the modifiers of
  the `expand` binds are held, the indicator covers the tile, and each `expand <dir>` pushes
  that edge of the cover over the windows that way, by the nearest one's extent that way. A
  window reaching past the tile's side loses the part under the cover; one that would be
  covered whole gives up half instead, so no window goes and every one stays a rectangle;
  empty space is simply taken. Where the tile can't grow that way (the screen's edge, or no
  way that keeps every window a rectangle), it shrinks toward it instead, its edge behind
  following halfway: the windows behind that line up along the space it leaves take it,
  otherwise it stays empty. So shrinking one way and growing another turns tiles around (two
  side by side, Up then Right: one over the other). The same way again goes on through the
  next windows, the opposite way takes a step back, and two ways at right angles can be
  combined. Letting go of
  the modifiers applies it in one go; Escape or `cancel` drops it, and started from
  `rini msg` it waits for `commit`).
- **Tab groups:** `group <toggle|dissolve|pop [dir]|next|prev|add <dir>|dir>`; `group toggle`
  makes the focused window a group or takes it out of the group it's in (the others stay
  grouped), `group dissolve` breaks the whole group up; `group <dir>` joins the
  neighbour's group that way or, from a group, takes the window out of it to that side; new
  windows join a focused group.
- **Switching windows (Alt+Tab):** `switcher <next|prev|commit|cancel>`. The windows of every
  workspace in a row over the blurred screen, by when each was last used on purpose (clicked,
  touched or typed into; a window the focus only passed through doesn't count): the focused one
  on the left, the one used before it picked, older ones on to the right. `next` opens it, or goes on to an older one
  (`prev`: back; opening, the oldest); letting go of the modifiers that opened it goes to the
  picked window (its workspace slides over, its board and tab come up), as do Enter and a click;
  Escape or a click elsewhere stays. Under each window: its title and its workspace. Nothing
  shows if the modifiers go within a tenth of a second, so a quick Alt+Tab just switches.
- **Every board (Mod+Tab):** `overview <next|prev|up|down|left|right|commit|cancel>`. Every
  workspace as a column of its boards (in rail order) over the blurred screen, side by side,
  each column's board that's up in the middle row; `up`/`down` slide the picked column under
  the selection, which stays in the middle row, `left`/`right` (and `next`/`prev`, which open
  it) pick another column, scrolling sideways when they don't all fit. Letting go of the
  modifiers that opened it (or Enter, or a click on a board) brings that board up; Escape
  stays. Opened from `rini msg`, either stays open until Enter or Escape.
- **The menu island and rail:** `rail <full|compact|hidden|cycle>` on the active output (it
  starts as `[[output]] rail` or `[layout.rail] mode` says).
- **Shell:** `launcher [toggle|open|close|type <text>]`, `hub [toggle|open|close] [page]`
  (pages: home, power, monitors, wifi, bluetooth, media, weather, system, settings, external plugin ids),
  `lock`, `volume <up|down> [step]`, `volume set <percent>`, `volume mute`, `mic-mute`,
  `brightness <up|down|set> …`, `player <play-pause|play|pause|next|previous|stop>`,
  `weather <refresh|place <name>>`, `plugin <id> <args…>`, `notifications <dnd [on|off|toggle]|
  clear|dismiss [id]|invoke <id> [action]|pick [toggle|close|up|down|left|right|select|dismiss]|
  take-over>` (`pick`: the waiting notifications under the menu island), `clipboard <paste|copy|remove> [n]`
  (the n-th newest copy), `clipboard clear`, `clipboard pick [toggle|close|up|down|select|paste|remove]`
  (the history under the menu island, with the keyboard).
- **Power:** `session <lock|logout|suspend|reboot|poweroff>`, `keep-awake
  <off|monitors|machine|lid|cycle>`, `power-profile <name|cycle>`, `lid <open|close>` (testing).
- **Night light:** `night <on|off|toggle>` switches it by hand until its schedule next changes
  (for good with no schedule), `night auto` goes back to the schedule, `night preview <kelvin|off>`
  shows a warmth on every monitor for now.
- **Testing:** `pointer move <x> <y>`, `pointer click [left|right|middle]` act as the mouse;
  `touch tap <x> <y>`, `touch down|move <slot> <x> <y>`, `touch up <slot>` as a touchscreen;
  `key press|release|tap <key>` as the keyboard (binds and all; key names as in binds, e.g.
  `Alt_L`, `Tab`).
- **Screenshots:** `screenshot [screen|region|all] [edit]`: the focused screen (or a region picked
  with slurp, or every screen) saved under `[screenshot] dir` and copied, or with `edit` handed to
  `[screenshot] editor`. The screens hold still from the moment it's asked for (the island's
  toolbar folded away first, if its button was clicked) until grim is done, so the shot shows
  that moment while a region is picked; slurp and the pointer stay live over it. Print and the
  XF86 keys reach their binds over the launcher, the hub and the island's lists, and slurp's
  overlay shows (and takes the pointer) over them.
- **Windows and workspaces:** `spawn <cmd>`, `close [id]` (the focused window, or one from
  `rini msg windows`), `quit`, `reload`, `fullscreen`,
  `maximize`, `toggle-floating`, `pin` (on every board and workspace, or back onto the board),
  `workspace <n|next|prev|back>`, `move-to-workspace <n> [silent]`,
  `toggle-scratchboard [name]`, `move-to-scratchboard [name]` (other special workspaces by name), `focus-output <dir|next|name>`,
  `move-to-output <…>`, `send-shortcut <copy|cut|paste>`, `dpms <on|off|toggle>`, `keys [toggle|open|close]` (the keys sheet).

The default binds follow a few rules: **Mod** with a key goes there or opens it (Mod+arrows
focus), adding **Shift** moves the focused window along (with PgUp/PgDn: the board itself),
**Ctrl** changes a size, and **Alt** changes how windows are laid out; Shift goes the other way
in Alt+Tab, Mod+Tab and Mod+Alt+T.

Mod+/ every bind in words (sorted: select, move, resize, …), Mod+Space launcher, Mod+L lock,
Mod+N the waiting notifications under the island, Mod+Shift+N the notifications page,
Mod+Shift+X the hub (Mod+Alt+C its home page, Mod+Z settings), Mod+1–9 switch workspaces
(Mod+Shift+1–9 move the window there, Mod+Shift+S to the scratchboard and Mod+Shift+~ to the
console, staying where you are; Mod+Ctrl+Tab back to the last workspace), Mod+Up/Down walk the
tiles and on through the rail's boards, Mod+PgUp/PgDn go straight to the board above or below
(Mod+Shift+PgUp/PgDn move the board), Mod+BackSpace back to the last board, Mod+= a blank board
right after this one (Mod+Shift+= takes the window there), Mod+Left/Right focus and
Mod+Shift+arrows swap tiles (Mod+Shift+Up/Down past the board's edge move the window to the board
above or below), Mod+Ctrl+arrows resize, Mod+Ctrl+Shift+arrows (held) grow the tile over its
neighbours, Mod+G groups the window or takes it out of its group, Mod+Alt+Shift+arrows join the
neighbour's group or leave it that way, Mod+] and Mod+[ switch tabs, Alt+Tab switches windows,
Mod+Tab shows every workspace's boards, Mod+Alt+arrows choose where the next window opens
(Mod+Alt+BackSpace back to automatic; holding Mod+Alt shows the spot, blurred in the accent
colour, and Mod+Alt+Space opens the launcher with it still marked), Mod+P pins the window to
every board, Mod+F fullscreen, Mod+Ctrl+F maximize, Mod+M cycles the menu island and rail (full,
compact, hidden), Mod+B picks from the clipboard history (Up/Down, Enter pastes, Shift+Enter only
copies, Backspace removes it, Escape closes), Print picks an area, saved and copied (Mod+Print
picks one for `[screenshot] editor`, Shift+Print takes the whole screen), and the media keys
change volume and brightness and control the playing media player.

The menu island's widgets and their places (`[menu] top`, `bottom`, `temporary`; each lane is
right-aligned beside the clock or the date, the workspace number in the middle of its row), the theme
(`[theme]`), the idle times (`[idle]`) and plugins (`[plugins.<id>]`) are in the default config
with comments; the hub's Settings, Power, Monitors and Input pages change them and write them back
into `config.toml`, comments and all (a backup is kept as `config.toml.bak-rini`).

Night light (`[night]`) warms the white point through the monitors' gamma tables (so screenshots
stay true). `schedule` is `off` (only by hand), `sun` (sunset to sunrise at `[night]` or
`[plugins.weather]` latitude and longitude; without a place, `start` and `end` stand in), `times`
(`start` to `end`, across midnight too) or `always`; `temperature` is the warmth at night
(1500–6500 K) and `fade` the minutes it takes to warm up after the start and to cool down
before the end. `[[output]] night = false` leaves a monitor out. Switched by hand (`night on`, the
Monitors page, the toolbar's moon or the home tile), it stays so until the schedule next changes.
While an app holds a monitor's gamma table (wlr-gamma-control, e.g. noctalia's night light), it
decides; rini's comes back when it lets go. It needs the DRM backend (nested and headless
outputs have no gamma table; the Monitors page says so).

A touchscreen is on the monitor `[[input.device]] output` names (a connector or `desc:`, as
`[[output]] match`), else the built-in panel, else the first; the Monitors page can move it to
another monitor ("Use … here") and turn touch off per monitor (`[[output]] touch = false`;
touches there are ignored and don't wake the screens).

Keep-awake has four levels: **off**; **monitors** (screens stay on: no lock, screen-off or
sleep); **machine** (the screen may lock and turn off, the machine doesn't sleep); **lid**
(keeps running with the lid closed). It starts at `[idle] keep_awake` (off) on every start.

Media and calls keep the session awake by themselves. A video playing or a video call keeps the
screen on (no lock, screen-off or sleep); audio playing or a call without video keeps only the
machine up (the screen locks and goes off as usual). rini serves the D-Bus requests browsers and
Electron apps make for this (`org.freedesktop.ScreenSaver`, `org.freedesktop.PowerManagement`:
Chromium's "Playing video", "Playing audio", "WebRTC has active PeerConnections") and honours
Wayland idle inhibitors; when a stage comes due it also asks PipeWire about apps that don't ask
(the camera in use, an app recording the microphone, one playing sound). A call is a video call
while the camera is on or the calling app's window shows moving video. The keep-awake slot in
the menu island then shows a note, a phone, a screen or a camera (hover it for who); once it ends,
the idle times count from then. None of this holds the lid: closing it sleeps as usual. Unlocking
(a fingerprint too) counts as being back, so screen-off and sleep start over. `rini msg idle`
shows what holds.

`pin` shows a window on every board, and it goes along when its output shows another workspace.
A tiled window gets a band along the canvas edge it's nearest to, as wide as it is and at most
half the canvas (more if the app needs it); it keeps its own height (or width) in it where it
was, and every board tiles the rest, so nothing overlaps (a calculator next to whatever board
is up, and in every board's preview in the rail). `focus` and `focus next` go into and out of it;
`resize` moves the band's inner edge, from it or from the tile beside it, and resizes it along
the band; `move` takes it across to the other side, or along the band to its end and from there
onto that edge. Maximized windows stop at the band; fullscreen ones cover it. A floating window
floats where it is, above every board. `pin` again, `toggle-floating`, or moving the window to a
board or workspace puts it back onto the current board.

`board toggle-pin` (Mod+Shift+P) pins a whole board: it shows at the bottom of the menu island
(in a compact or hidden rail, while it peeks out), belonging to every workspace. It lives in one
workspace at a time; bringing it up from another workspace (a click, the board keys, `focus-or-board`,
a three-finger swipe or the overview) brings it, and its windows, over there, and unpinning
leaves it in the workspace it's in. A pinned board that empties is unpinned.

The rail never goes under the menu island: it keeps clear of the menubar, the pinned boards, the
toolbar and tray folding out while the pointer is on the island, and one item under it (the first
notification pop-up, or the latest copy), following the island as it grows and shrinks. Lists
opened with the keys (Mod+B, Mod+N) and further pop-ups float over the rail instead, the pinned
boards moving down with the island. The island is outlined, with what's behind it blurred
(`[decoration] window_blur`).

Mod+N opens the waiting notifications under the island like the clipboard list: Up/Down choose
one, Left/Right what to do with it (open it, one of its buttons, reply, dismiss), Enter does it.
A reply is typed right there (Enter sends it, Escape goes back); Backspace dismisses, Escape or a
click elsewhere closes. Mod+Shift+N opens the hub's notifications page. Pinned windows and the windows of pinned boards have borders of
their own (`[decoration] pinned_active_border` / `pinned_inactive_border`, the theme's tertiary
colours by default).

Picture-in-picture windows are pinned floating in the bottom right corner, without taking the
focus: browsers' video windows (YouTube's in Chromium, Firefox's) and Chromium's pop-out windows
(Google Meet's and Jitsi Meet's calls, any site's Document Picture-in-Picture), recognised by
Chromium leaving its name off their titles. Window rules also catch a window that gets its title
or app id late (in its first ten seconds, unless it was placed by hand). A window rule's `pin = true` pins a window as it opens (in a
band, or floating if it floats), `pin = false` keeps picture-in-picture from being pinned.

With `general.mouse_follows_focus` (on by default) the pointer moves into a window that gets the
focus from the keyboard, or by opening or closing; a click leaves it where it is.

Windows only seen in the rail get few frame callbacks (at most `thumbnail_fps` a second, and
only when their output redraws anyway), hidden ones none, so apps hardly draw what nobody sees.
The windows of an app playing media or in a call get one every refresh wherever they are, so
their video keeps going and their rail previews move: a playing MPRIS player, an app that asked
over D-Bus to keep the screen on or said it's in a call ("WebRTC has active PeerConnections"),
one recording the microphone, or a window holding an idle inhibitor (matched by process, a
browser's helper process to the browser's windows). `rini msg idle` lists them as `live_pids`.

`send-shortcut` sends Ctrl+C/X/V, or Ctrl+Shift+C/V to terminals (by their .desktop files, the
usual app ids and `clipboard.terminals`; cut copies there), which gives macOS-style Mod+C/X/V
everywhere.

## Priority

A compositor should win the CPU over the apps it draws. Started by greetd, rini inherits
greetd's priority, which ananicy-cpp sets low (nice 16, idle I/O). So at start it raises its
event loop to `[general] nice` (-11 by default) as far as `RLIMIT_NICE` allows (members of the
usual `audio` or `realtime` groups may go to -11), with normal I/O, and its worker threads and
the apps it launches start at nice 0. `[general] realtime = true` asks for realtime scheduling
(SCHED_RR) instead, within `RLIMIT_RTPRIO`. With ananicy-cpp, `resources/ananicy/rini.rules`
treats rini like niri or sway; `sudo setcap cap_sys_nice+ep` on the binary lifts the limits
(and gets the GPU context high priority on drivers that want CAP_SYS_NICE for it, like Intel's
xe). The log says what it got (`priority:` and `GPU context priority:`).

## IPC

```sh
rini msg board next               # any action
rini msg windows                   # or workspaces, outputs, focused, pointer, version, theme, panel, widgets, services, clipboard, night, interactions, overlay, plugins
rini msg event-stream              # one JSON line per state change
```

The socket is `$XDG_RUNTIME_DIR/rini.$WAYLAND_DISPLAY.sock` (`$RINI_SOCKET` in children).
`event-stream` plus `rini msg workspace N` replace the Hyprland socket for bar widgets.

## How it's built

- `src/layout/set.rs`: boards (`Set` in the code), tiles (tabs) and the rail (`Strip`) with its
  trailing empty board;
  `src/layout/tiling.rs`: the `Tiling` trait and dwindle.
- `src/layout/stage.rs`: the rail and canvas geometry, a port of the hypr-stage plugin's
  `stripLayout()` (one slot per board).
- `src/layout/pin.rs`: the bands of pinned tiles: where a window docks, and the canvas left for
  the boards once the bands are taken off.
- `src/layout/tilt.rs`: its perspective math, inverted per pixel; the same math drives the
  plane shader (`src/render/shaders.rs`) that draws each window into its part of a tilted slot,
  and click hit-testing.
- `src/wm/`: windows, workspaces, outputs, board actions and the redraw state machine.
- `src/render/`: element collection, thumbnails (offscreen copies with mipmaps, re-rendered
  only on commit and at most `thumbnail_fps`), rounded clipping, borders, animations, the
  wallpaper, and the blur behind special workspaces (`blur.rs`: an offscreen copy redrawn on
  damage, dual-Kawase pixel shaders).
- `src/ui/`: cairo/pango drawing into textures that redraw only when their content changes:
  tab bars, rinilaunch (`.desktop` index, icon themes, fuzzy ranking), the lock screen (PAM on a
  worker thread), the media actions, the system status (`sysinfo.rs`) and the processes behind
  the System page's graphs (`procs.rs`, on a thread only while a flyout shows them), and
  `node/`, the declarative toolkit plugin pages are made of (layout, drawing, hit regions).
- `src/rinimenu/`: the menu island (with its toolbar and the notification pop-ups, `popups.rs`),
  the hub (`panel.rs`), the plugin interface, the built-in plugins and the host for external
  ones.
- `src/services/`: D-Bus services (UPower, power profiles, logind, NetworkManager, BlueZ with a
  pairing agent, MPRIS, fprintd, and the notification server) as supervised tasks on one
  thread, sending snapshots to the event loop; weather and album art through curl on workers. `RINI_SERVICES=off|dbus|fixture:<json>` (headless runs
  default to off, so tests can't act on the machine); `RINI_NOTIFICATIONS=dbus` runs the
  notification server alone, for tests in a private bus (`dbus-run-session`).
- `src/power/`: idle stages, keep-awake, the lid, lock before sleep.
- `src/night.rs`: night light: sunrise and sunset, the white point for a temperature, the schedule
  (with fades and switching by hand) and the gamma tables it sets, behind any gamma client's.
- `src/input/touch.rs`: touchscreens: which monitor each is on, touches to clients or acting as
  the mouse on rini's own things.
- `src/theme/`: Material color roles, palettes generated from the wallpaper or an accent
  (material-colors), cached for the next start.
- `src/protocols/`: ext-workspace, wlr-foreign-toplevel, wlr-gamma-control and
  wlr-output-management servers.
- `src/backend/`: DRM (`udev.rs`), nested (`winit.rs`) and headless backends.
- `resources/logo/`: the logo, light and dark (`rini-light.svg` / `.png`, `rini-dark.svg` / `.png`), the
  mark drawn in the theme's colours (`rini-mark.png`) and the session's icon (`rini.png`), all
  drawn by `scripts/rini-logo.py`.

Frame pacing follows niri's approach:
- **Redraw coalescing:** a per-output redraw state machine renders at most once per event-loop
  iteration and once per refresh cycle.
- **Frame clock:** animations are sampled at the predicted presentation time.
- **No idle frames:** when nothing changed, nothing is submitted; an estimated-vblank timer paces
  frame callbacks instead.
- **Callback throttling:** each surface gets at most one frame callback per cycle, and invisible
  ones get none.

The DRM and nested backend setup is adapted from smithay's MIT-licensed `anvil` example.
