# Writing irin plugins

An irin plugin is a program, in any language, that adds things to the desktop:

- **widgets** in the menu island (a glyph, a short text, a small bar);
- **toolbar buttons** under the island;
- a **page** in the hub, built from a tree of nodes (labels, buttons, switches, sliders, lists,
  graphs…);
- a **tile** on the hub's home page;
- **notifications**: pop-ups under the island and cards on the notifications page, with
  buttons in colours of your choosing, progress bars, answers typed in place, and updates in
  place (a timer counting down).

It talks to irin with **JSON lines**: one JSON object per line, irin's messages on the
plugin's stdin and the plugin's on its stdout. stderr goes to irin's log. The plugin runs as
its own process: it can't freeze or crash the compositor, and if it exits, irin starts it
again.

Four plugins come with irin as examples, all Python with the standard library only:
[`examples/plugins/demo`](../examples/plugins/demo) (everything a plugin can do, in one file),
[`examples/plugins/fans`](../examples/plugins/fans) (the fan speed from hwmon),
[`examples/plugins/desk`](../examples/plugins/desk) (a standing desk over Bluetooth: a helper
process per job, a countdown notification with Cancel, a move with progress and Stop) and
[`examples/plugins/ai-usage`](../examples/plugins/ai-usage) (sources from a config file, work
in a thread, a widget that shows only when something needs attention).

- [Quick start](#quick-start)
- [Installing a plugin while you write it](#installing-a-plugin-while-you-write-it)
- [How a plugin runs](#how-a-plugin-runs)
- [Messages from the plugin](#messages-from-the-plugin)
- [Messages to the plugin](#messages-to-the-plugin)
- [Widgets](#widgets)
- [Toolbar buttons](#toolbar-buttons)
- [Pages and tiles](#pages-and-tiles)
- [Node reference](#node-reference)
- [Notifications](#notifications)
- [Colours](#colours)
- [Calling irin back](#calling-irin-back)
- [Limits and good manners](#limits-and-good-manners)
- [Debugging](#debugging)
- [Versions](#versions)
- [More examples](#more-examples)

## Quick start

A folder with a manifest and a program:

```
~/.local/share/irin/plugins/hello/
├── plugin.toml
└── hello
```

`plugin.toml`:

```toml
name = "Hello"
exec = "./hello"
```

`hello` (made executable with `chmod +x hello`):

```python
#!/usr/bin/env python3
import json, sys, time

def send(message):
    print(json.dumps(message), flush=True)

send({"type": "hello", "api": 1, "title": "Hello", "widgets": [{"id": "time", "title": "Seconds"}]})
for line in sys.stdin:                      # irin's messages, one per line
    message = json.loads(line)
    if message["type"] == "init":
        send({"type": "widget", "id": "time", "view": {"glyph": "󰥔", "text": time.strftime("%S")}})
    elif message["type"] == "shutdown":
        break
```

Open the hub's **Settings**, find **Hello** under **Plugins**, switch it on, then pick
**Seconds** for a lane in the **Menu island** rows above. (This one only updates when irin
says something; the [demo](../examples/plugins/demo/demo) shows a loop that also wakes up on a
timer.)

## Installing a plugin while you write it

### The plugins folder

Plugins live in `$XDG_DATA_HOME/irin/plugins` (`~/.local/share/irin/plugins`), a folder each.
The folder's name is the plugin's **id**: lowercase letters, digits, `-` and `_`, at most 40
characters, and not the id of a built-in plugin (`home`, `power`, `weather`, `settings`…).

A folder can be a symbolic link, which is the easy way to work on a plugin from a checkout:

```sh
ln -s ~/code/my-plugin ~/.local/share/irin/plugins/my-plugin
```

irin looks at the folder when it starts, whenever the config is saved, and whenever the hub
opens. A plugin that's found **doesn't start by itself**: it's listed in Settings, off, until
it's switched on there. Switching it on writes this into `config.toml`, and off writes
`enabled = false`:

```toml
[plugins.my-plugin]
enabled = true
```

### `plugin.toml`

```toml
name = "Fan speed"                       # shown in Settings and as its title until it says hello
description = "The fan speed from hwmon" # shown in Settings while it's off
glyph = "󰈐"                              # a Nerd Font glyph: its hub tab, its notifications' icon
exec = "./fan-speed"                     # what to run (required)
api = 1                                  # the protocol version it speaks

[settings]                               # defaults for its settings
units = "krpm"
```

- `exec` is a shell command run in the plugin's folder: `"./my-plugin"`,
  `"python3 main.py"`, `"node index.js"`. It runs as `/bin/sh -c "exec <exec>"`. For anything
  more than one command, write a script: a `;` or `&&` chain would run the shell's `exec` on
  its first command only.
- Unknown keys are ignored. A manifest that doesn't parse, lacks `exec` or asks for a newer
  `api` is listed in Settings with the reason, and can't be switched on.

### Settings

A plugin's settings are its `[plugins.<id>]` table in `config.toml`, minus `exec` and
`enabled`, over the manifest's `[settings]` defaults:

```toml
[plugins.fans]
units = "rpm"          # sent to the plugin as {"units": "rpm"}
```

The plugin gets them in `init`, and again in a `settings` message whenever they change (irin
reloads the config on save).

### Without the folder

A plugin can also be run straight from the config, with its own `exec`:

```toml
[plugins.fans]
exec = "~/code/irin/examples/plugins/fans/fan-speed"   # ~ is expanded
# enabled = false                                       # configured but stopped
units = "krpm"
```

An `exec` in the table also wins over an installed plugin's, which helps when trying out
another build of it. Settings lists such plugins too ("from the config").

## How a plugin runs

**Environment.** The program gets the session environment, plus:

| Variable | What |
|---|---|
| `IRIN_PLUGIN` | Its id. |
| `IRIN_PLUGIN_DIR` | Its folder (installed plugins only; also its working directory). |
| `IRIN_SOCKET` | irin's IPC socket, for `irin msg …` ([below](#calling-irin-back)). |
| `WAYLAND_DISPLAY`, `DISPLAY` | The session's displays, for anything graphical it starts. |
| `XDG_CURRENT_DESKTOP`, `XDG_SESSION_TYPE` | `irin`, `wayland`. |

Variables from the config's `[env]` table are set too. The plugin runs at normal priority
(nice 0) even if irin runs higher, and gets `SIGTERM` if irin itself dies.

**Lifecycle:**

1. irin starts the program and sends `init` (its id, settings and the theme).
2. The plugin sends `hello` (its title, widgets, toolbar buttons, whether it has a page). It
   counts as running from then on. Send `hello` first, before or after reading `init`.
3. From then on, both sides send messages whenever they like: the plugin its widgets, page,
   tile and notifications as they change; irin events, settings and theme changes.
4. Before stopping it (switched off, uninstalled, irin quitting), irin sends `shutdown`, then
   kills the process **right away**. Don't count on time to clean up.

**Exits.** If the plugin exits (or its stdout closes), irin starts it again after 1 s, then 2,
4, 8… up to a minute between tries; saying `hello` resets the wait. While it's down, its
widgets disappear, its page says why it isn't running, and Settings shows the reason with
the last line it wrote to stderr. Its notifications stay, and once it's back it can update
the live ones by their keys; picking an action on one while the plugin is down does nothing.

## Messages from the plugin

Every message is one line: a JSON object with a `type`. Unknown types are ignored.

| Type | Fields | What |
|---|---|---|
| `hello` | `api`, `title`, `glyph`, `widgets`, `tools`, `page` | Who it is. [Below](#hello). |
| `widget` | `id`, `view` | A widget's look; `view: null` hides it. [Widgets](#widgets). |
| `tool` | `id`, `view` | A toolbar button's look; `view: null` hides it. [Toolbar buttons](#toolbar-buttons). |
| `flash` | `id` | Shows the widget across the row under the clock for a moment. |
| `page` | `node` | Its hub page as a node tree; `null` clears it. [Pages](#pages-and-tiles). |
| `tile` | `node` | A tile for the hub's home page (usually a `tile` node); `null` clears it. |
| `notify` | `id`, `summary`, … | Posts or updates a notification. [Notifications](#notifications). |
| `notify-close` | `id` | Takes a notification back. |
| `log` | `level`, `message` | A line in irin's log; `level` is `info`, `warn` or `error`. |

### `hello`

```json
{"type": "hello", "api": 1, "title": "Fans", "glyph": "󰈐",
 "widgets": [{"id": "rpm", "title": "Fan speed"}],
 "tools": [{"id": "boost", "title": "Boost", "glyph": "󰓅"}],
 "page": true}
```

| Field | What |
|---|---|
| `api` | The protocol version it speaks (1). |
| `title` | Its name, at most 40 characters: its hub tab's tooltip, Settings, its notifications' app name. |
| `glyph` | A Nerd Font glyph, at most 4 characters: its hub tab, and its notifications without an icon. |
| `widgets` | Up to 16, each `{"id", "title"}`; `title` is what Settings lists. |
| `tools` | Up to 8 toolbar buttons, each `{"id", "title", "glyph"}`. |
| `page` | Whether it has a page (a tab in the hub). |

Sending `hello` again replaces all of this (a plugin can add widgets later).

## Messages to the plugin

| Type | Fields | When |
|---|---|---|
| `init` | `api`, `id`, `settings`, `theme` | Right after it starts. |
| `settings` | `settings` | Its settings changed. |
| `theme` | `theme` | The palette changed (a new wallpaper, light and dark). |
| `visible` | `page` | Its page was shown (`true`) or hidden: a good time to start or stop work. |
| `event` | `id`, `event` | Something happened on its page, its tile or a toolbar button. [Events](#events). |
| `notification` | `id`, `event` | Something happened to one of its notifications. [Events](#notification-events). |
| `ipc` | `args` | `irin msg plugin <id> <args…>` was run. |
| `shutdown` | | It's about to be stopped. |

`theme` (in `init` too) carries the light or dark mode and every palette colour:

```json
{"mode": "dark", "colors": {"primary": "#c4a7e7", "on_primary": "#2e1f42", "surface": "#1e1e2e", "…": "…"}}
```

The names are the [colour roles](#colours). Most plugins don't need them: nodes and views take
role names and irin resolves them, so they follow the theme by themselves.

## Widgets

A widget is declared in `hello` and drawn from the last `widget` message:

```json
{"type": "widget", "id": "rpm", "view": {"glyph": "󰈐", "text": "2.1k", "progress": 40, "color": "error", "bar": "primary", "boxed": false, "reserve": "8.8k"}}
```

| Field | What |
|---|---|
| `glyph` | A Nerd Font glyph (at most 8 characters). |
| `text` | A short text (at most 64 characters). |
| `progress` | 0–100: a small bar under the text. |
| `color` | The glyph's and text's [colour](#colours): a role, `role/alpha` or hex (the island's text colour by default). |
| `bar` | The bar's [colour](#colours) (the accent by default). |
| `boxed` | Drawn in a rounded box (as the workspace number is). |
| `reserve` | The widest text you expect (`"100%"`, `"8.8k"`): its width is kept, so the widgets beside it don't move as the text changes. Numbers keep the widest width they've had anyway. |
| `hint` | What shows under the clock while the pointer rests on the widget (`"Claude: 92% of the 5-hour window"`), up to 200 characters. |

All fields are optional; `"view": null` hides the widget. The user places widgets in Settings
or in the `[menu]` lanes of `config.toml`, by the name `<plugin>:<widget>`:

```toml
[menu]
top = ["workspace", "fans:rpm"]
temporary = ["fans:rpm"]   # shown under the clock for a moment when it changes
```

`flash` shows a widget under the clock for a moment, whatever lane it's in. A click on a widget
opens the plugin's page (the home page if it has none).

## Toolbar buttons

Declared in `hello`'s `tools`, drawn from the last `tool` message:

```json
{"type": "tool", "id": "boost", "view": {"glyph": "󰓅", "active": true, "badge": "2"}}
```

| Field | What |
|---|---|
| `glyph` | Its glyph (the one in `hello` until then). |
| `active` | Lit, as a switch that's on. |
| `badge` | A small count in its corner (at most 4 characters). |

The user adds it to the toolbar in Settings (or `[menu] toolbar = [..., "fans:boost"]`). A click
comes as an event with the id `tool:<tool>` and the mouse button (272 left, 273 right, 274
middle):

```json
{"type": "event", "id": "tool:boost", "event": {"kind": "click", "button": 272}}
```

## Pages and tiles

A plugin with `"page": true` gets a tab in the hub. Its page is the node tree it last sent:

```json
{"type": "page", "node": {"type": "column", "gap": 10, "children": [
  {"type": "label", "text": "Fans", "style": "title"},
  {"type": "segmented", "id": "units", "options": ["k rpm", "rpm"], "selected": 0}
]}}
```

irin lays it out to the hub's width, draws it in the theme's colours and fonts, scrolls it,
and handles the pointer, the keyboard and touch on it. Interactive nodes have an `id`, which
comes back in events. irin puts a line saying where the page comes from above it, and a note
while the plugin isn't running.

Send the page again whenever it should change; irin redraws only when it does. Pages are
cheapest built only while shown: `visible` tells when.

A `tile` message puts a node on the hub's home page, beside the built-in tiles (usually a
`tile` node; clicking it sends an event with its id).

### Events

```json
{"type": "event", "id": "units", "event": {"kind": "select", "index": 1}}
```

| Kind | From | Fields |
|---|---|---|
| `click` | `button`, `tile`, `graph` with an `id`, toolbar buttons | `button` for toolbar buttons |
| `toggle` | `toggle` | `value`: the new state |
| `select` | `segmented` | `index` |
| `slide` | `slider` | `value` (0–1), `done`: the drag ended (or a single click or wheel step) |
| `step` | `stepper` | `delta`: -1 or 1 |
| `item` | `list` | `key`: the row's; the event's `id` is the list's |
| `submit` | `input` (Enter), `button` with `submit` | `text`: what was typed |

Events don't change the page by themselves: a switch flipped by the user shows its new state
once the plugin sends the page again with the new `value`.

## Node reference

Every node is an object with a `type`. Numbers are logical pixels unless said otherwise;
fields marked optional may be left out. A node type irin doesn't know takes no space.

**Layout**

| Type | Fields | What |
|---|---|---|
| `column` | `children`; optional `gap`, `align` | Children top to bottom; by default each as wide as the column. |
| `row` | `children`; optional `gap`, `align` | Children left to right, centred vertically by default. A `spacer` without a size takes what's left. |
| `grid` | `columns`, `children`; optional `gap` | Children in equal columns, row by row. |
| `card` | `child`; optional `fill` (a colour), `padding` | A rounded panel around its child. |
| `scroll` | `id`, `max_height`, `child` | Its child, at most `max_height` tall, scrolled with the wheel or a finger. |
| `strip` | `id`, `cell`, `children`; optional `gap` | One row of children `cell` wide each, scrolled sideways (a swipe, or the wheel over it) when they don't fit. |
| `separator` | | A thin line across. |
| `spacer` | optional `size` | Fixed space; without a size, whatever is left in a row. |

`align` is `start`, `center` or `end` (left out: columns stretch their children, rows centre
them).

**Content**

| Type | Fields | What |
|---|---|---|
| `label` | `text`; optional `style`, `color`, `wrap` | Text. `style`: `body` (default), `title` (bold, larger), `dim` (secondary), `small` (captions), `big` (a large number). It's cut short with "…" unless `wrap` lets it take more lines. |
| `glyph` | `glyph`; optional `size`, `color` | A Nerd Font glyph. |
| `image` | `src`, `size`; optional `round` | A picture `size` square: `file:<path>` (`~` works), `icon:<name>` (from the icon theme) or `url:<https…>` (downloaded once and cached). `round` makes it a circle. |
| `progress` | `value` (0–1); optional `color` | A bar. |
| `graph` | `values` (each 0–1, oldest first); optional `color`, `height` (64 by default), `span`, `id`, `active` | A filled line of recent values, the newest at the right; `span` values fill the width (all of them by default). With an `id` it can be clicked (a `click` with that id); `active` rings it in its colour. |
| `table` | `columns`, `rows`; optional `color` | Rows of text in columns under a header. Each column: `title`; optional `width` (without one it takes what the others leave, as a name column does) and `align` (`end` for figures, drawn in a monospace font so they line up). Each row: `cells` (a text per column); optional `bar` (0–1, a faint bar behind the row in `color`, the accent by default) and `dim` (secondary, as totals are; a line goes above the first one). Each row counts as a node toward the limit. |
| `list` | `id`, `items` | Rows; clicking one sends `item` with its `key`. Each item: `key`, `title`; optional `subtitle`, `glyph`, `trailing` (text at its end), `active` (highlighted), `expanded` (a node shown under it). |
| `tile` | `id`, `glyph`, `label`; optional `detail`, `active` | A large button with a glyph badge, as on the home page; `active` lights it. |

**Controls**

| Type | Fields | What |
|---|---|---|
| `button` | `id`; optional `label`, `glyph`, `variant`, `color`, `text_color`, `vertical`, `enabled`, `countdown`, `submit` | A button. `variant`: `normal` (default), `primary`, `danger`, `ghost` (no background until hovered). `color` gives it a fill of its own (a [colour](#colours)), its text in a colour that suits it unless `text_color` says. `vertical` puts the glyph above the label. `enabled: false` greys it out. `countdown` (0–1) draws a ring around it. `submit` names an `input`: clicking sends that input's `submit` instead of a click. |
| `toggle` | `id`, `value`; optional `label`, `enabled` | A switch. |
| `segmented` | `id`, `options`; optional `selected` | A choice of a few, side by side. |
| `slider` | `id`, `value` (0–1); optional `glyph`, `label` | A slider; `label` shows its value. |
| `stepper` | `id`, `label`, `value` | `‹ value ›`, for stepping through choices. |
| `input` | `id`; optional `placeholder`, `secret` | A text field. Enter sends `submit` with the text; `secret` shows dots. Its text stays in irin until it's submitted. |

Example, a few together:

```json
{"type": "card", "child": {"type": "column", "gap": 8, "children": [
  {"type": "row", "children": [
    {"type": "glyph", "glyph": "󰈐", "color": "tertiary"},
    {"type": "label", "text": "Fans", "style": "title"},
    {"type": "spacer"},
    {"type": "toggle", "id": "auto", "value": true}
  ]},
  {"type": "slider", "id": "speed", "value": 0.4, "label": "40%"},
  {"type": "row", "gap": 6, "children": [
    {"type": "button", "id": "max", "label": "Full speed", "color": "error"},
    {"type": "button", "id": "quiet", "label": "Quiet", "color": "#2e7d32"}
  ]}
]}}
```

## Notifications

A plugin posts notifications with `notify`. They show where every notification does: as
pop-ups under the menu island, then on the hub's notifications page and in its history. They
follow the user's choices for them: per-app modes (the gear on a notification), the
`[[notifications.rule]]` rules, do not disturb, sounds. They need no notification server or
D-Bus.

```json
{"type": "notify", "id": "backup",
 "summary": "Backup finished", "body": "42 GB in 3 minutes",
 "icon": "drive-harddisk",
 "urgency": "normal", "mode": "normal",
 "progress": 100,
 "actions": [
   {"id": "open", "label": "Open", "color": "primary"},
   {"id": "delete", "label": "Delete", "color": "#b3261e", "text_color": "#ffffff"},
   {"id": "later", "label": "Later"}
 ],
 "default": "open"}
```

| Field | What |
|---|---|
| `id` | **Required.** The plugin's own key for it (1–64 characters). The same key again [updates it in place](#updating-in-place). |
| `summary` | **Required.** Its title (at most 256 characters). |
| `body` | Its text (at most 2048 characters). |
| `icon` | An icon name (`drive-harddisk`, from the icon theme) or a file path. Without one, the plugin's glyph. |
| `image` | A picture: a file path (or an icon name). Shown in the icon's place. |
| `urgency` | `low` (its pop-up shows for less time), `normal` (default) or `critical` (shows even while not disturbing, and stays until dismissed). |
| `mode` | How it's delivered: `mute`, `temporary`, `normal` or `stationary` ([below](#modes)). A request: the user's choice comes first. |
| `timeout` | How long its pop-up shows, in milliseconds (1.5 s to 10 min; the user's `[notifications] timeout`, 6 s by default, without one). |
| `progress` | 0–100: a progress bar under its text, on the pop-up and on the page. |
| `actions` | Up to 8 buttons, each `{"id", "label"}` (labels at most 40 characters), with an optional `color` (its fill) and `text_color`. The ids `default` and `inline-reply` are reserved. Buttons that don't fit in a row wrap onto the next. |
| `default` | The action a click on the notification itself picks: one of its actions' ids, or another key. |
| `reply` | `{"placeholder", "submit"}`: a field to type an answer into, on the notifications page (its pop-up gets a button opening it there). |
| `resident` | Stays after an action is picked (it's closed otherwise). |
| `transient` | Kept out of the history once it's gone. |
| `sound` | A sound theme name (`message-new-instant`, `complete`, `bell`…), a file path, or `false` for silence. Without one, the user's `[notifications] sound`. |
| `category` | A category such as `transfer.complete` or `im.received`, which rules can match. |
| `origin` | Where it's about inside the plugin: an account, a host. Shown after its app name. |
| `alert` | On an update: pops it up again, with its sound, as if it were new. |

`notify-close` takes it back:

```json
{"type": "notify-close", "id": "backup"}
```

A message with a mistake (an unknown `urgency` or `mode`, a colour that isn't one, a reserved
action id) is dropped, with the reason in irin's log. Fields irin doesn't know are ignored.

### Modes

| Mode | Its pop-up | Then |
|---|---|---|
| `mute` | None. | Straight into the history. |
| `temporary` | Shows for a moment. | Gone (into the history). |
| `normal` | Shows for a moment. | Waits under the bell, on the notifications page, until read. |
| `stationary` | Shows, and stays until dismissed (folded into an icon by the clock once its moment is over). | Stays until dismissed. |

Without a `mode`, a `critical` one is `stationary`, a `transient` one `temporary`, and the rest
`normal`. The user's choice for the plugin (the gear on its notification, a
`[[notifications.app]] match = "<plugin id>"` entry, or a rule) wins over the plugin's `mode`.
A `critical` notification always shows and stays, unless a rule that names critical ones says
otherwise. While the user doesn't want to be disturbed, only critical ones pop up; the rest
wait (temporary ones go straight to the history).

### Updating in place

Sending `notify` again with the same `id` while the notification is still there **updates it
in place**: its text, progress bar, buttons and their colours change where it is. It keeps its
pop-up (and the time its pop-up has left), its place under the bell and its age, and makes no
sound. That makes timers, downloads and anything else that counts possible:

```json
{"type": "notify", "id": "tea", "summary": "Tea timer", "body": "2:41 left", "progress": 10, "mode": "stationary", "resident": true,
 "actions": [{"id": "pause", "label": "Pause"}, {"id": "stop", "label": "Stop", "color": "error"}]}
```

…sent again every second with a new `body` and `progress`. Each update is the whole
notification: fields left out go back to their defaults, so send everything every time.

- `"alert": true` on an update pops it up again with its sound, as if new: the timer is done.
- An update that changes its urgency, or how the user's choices deliver it, also arrives as
  new.
- Once it's gone (dismissed, expired, read, muted), the plugin is told why
  ([below](#notification-events)), and the same `id` posts a new notification. Stop updating a
  notification the user has dismissed.
- Updates are messages like any other: once a second is fine, many a second isn't
  ([limits](#limits-and-good-manners)).

### Notification events

What happens to a plugin's notifications comes back to it, with the key it gave:

```json
{"type": "notification", "id": "backup", "event": {"kind": "action", "action": "open"}}
{"type": "notification", "id": "chat", "event": {"kind": "reply", "text": "On my way"}}
{"type": "notification", "id": "backup", "event": {"kind": "closed", "reason": "dismissed"}}
```

| Kind | When | Fields |
|---|---|---|
| `action` | A button was clicked, or the notification itself (its `default` action; `"default"` if it has none, and its page opens if the plugin has one). | `action`: the action's id |
| `reply` | An answer was typed into its field and sent. | `text` |
| `closed` | It's gone. | `reason` (below) |

| Reason | Why it closed |
|---|---|
| `dismissed` | Closed by hand, or cleared. |
| `expired` | Its pop-up ran out (temporary ones). |
| `opened` | An action was picked or an answer sent (not for `resident` ones). |
| `marked-read` | "Mark read" on the notifications page. |
| `muted` | The user's choice mutes it (also once a live one becomes muted). |
| `overflow` | Too many were waiting under the bell. |
| `closed-by-app` | The plugin took it back with `notify-close`. |

After `action` or `reply` on one that isn't `resident`, a `closed` event with `opened` follows.

### When things go away

- A plugin that **exits** (and is started again) keeps its live notifications and can update
  them by key. Clicks on them while it's down go nowhere.
- A plugin that's **switched off or uninstalled** leaves its notifications in place, without
  their buttons.
- After **irin restarts**, earlier notifications are still listed (not the transient ones)
  but without buttons, and the plugin can't update them any more: the same key posts a new one.

## Colours

Anywhere a colour goes (`color`, `fill`, `text_color`, `bar`), it can be:

- a **theme role**, which follows the wallpaper and light or dark: `primary`, `on_surface`,
  `tertiary_container`…;
- a role with an **alpha**: `on_surface/0.5`;
- a **hex** colour: `#rrggbb` or `#rrggbbaa`.

The roles (Material 3's, and `warning`):

| | |
|---|---|
| Accents | `primary`, `on_primary`, `primary_container`, `on_primary_container`, `secondary`, `on_secondary`, `secondary_container`, `on_secondary_container`, `tertiary`, `on_tertiary`, `tertiary_container`, `on_tertiary_container`, `inverse_primary` |
| Errors | `error`, `on_error`, `error_container`, `on_error_container` |
| Warning | `warning`: not Material's; an amber worked out from the theme (as light as `error`, its hue drawn toward `primary`). The built-in reminders use it (a monitor kept awake, do not disturb) and `error` for what needs a look (unread notifications). |
| Surfaces | `background`, `on_background`, `surface`, `on_surface`, `surface_variant`, `on_surface_variant`, `surface_dim`, `surface_bright`, `surface_container_lowest`, `surface_container_low`, `surface_container`, `surface_container_high`, `surface_container_highest`, `inverse_surface`, `inverse_on_surface` |
| Lines | `outline`, `outline_variant`, `shadow`, `scrim` |

A button with a `color` and no `text_color` gets text that suits it: the role's own on-colour
(`primary` → `on_primary`, a surface → `on_surface`), or for a hex colour, near-black or
white, whichever stands out more.

## Calling irin back

A plugin can run any `irin msg` command: `IRIN_SOCKET` in its environment points `irin msg`
at the right session.

```sh
irin msg workspace 2                 # any action a bind can do
irin msg windows                     # queries: windows, workspaces, outputs, focused, notifications, plugins…
irin msg event-stream                # one JSON line per change, for as long as it's open
```

Talking to the socket directly works too: connect to `$IRIN_SOCKET`, write
`{"action": "workspace 2"}` or `{"query": "windows"}` and a newline, and read one JSON line back.

The other way round, `irin msg plugin <id> <args…>` sends the plugin an `ipc` message with
the words; a bind can use it too:

```toml
[binds]
"Mod+F" = "plugin fans boost"   # the fans plugin gets {"type": "ipc", "args": ["boost"]}
```

## Limits and good manners

| Limit | |
|---|---|
| A line | 256 KiB; longer ones are dropped. |
| Messages | About 30 a second; beyond that they're dropped (and the log says so). |
| A page or tile | 2,000 nodes and 32 levels deep. |
| Widgets, toolbar buttons | 16 and 8. |
| Unread input | If the plugin stops reading its stdin, irin keeps about 1 MiB for it, then drops messages. |

- **Send only what changed.** irin keeps the last widget view, tool view, page and tile, so
  there's no need to repeat them. The demo has a five-line `send_changed` helper for this.
- **Build the page only while it's shown** (`visible`), and slow down background work while
  it's hidden.
- **Flush every line** (`print(..., flush=True)` in Python, `fflush`, `setvbuf`…): output that
  waits in a buffer reaches irin late, or never.
- **Read stdin.** A plugin that doesn't read its input never sees `shutdown` or events.
- **Don't block on stdin forever** if the plugin also has work on a timer: use `select`/`poll`,
  threads or an event loop.

## Debugging

- **The log.** Everything the plugin writes to stderr goes to irin's log as
  `plugin <id>: …`, with irin's notes about it (started, exited, bad messages, dropped
  messages). On a TTY session the log is wherever irin's output goes; `IRIN_LOG=debug` says
  more.
- **Settings → Plugins** shows each plugin's state; for one that isn't running, why, with the
  last line it wrote to stderr.
- **`irin msg plugins`** says the same as JSON: the plugins folder, and each plugin's state,
  reason, last error and widgets. `irin msg notifications` lists the live notifications with
  their plugin, key and buttons.
- **By hand.** A plugin is just a program reading lines: run it in a terminal and type
  irin's messages yourself:

  ```sh
  cd ~/.local/share/irin/plugins/my-plugin
  ./my-plugin
  {"type":"init","api":1,"id":"my-plugin","settings":{},"theme":{"mode":"dark","colors":{}}}
  {"type":"visible","page":true}
  {"type":"event","id":"refresh","event":{"kind":"click"}}
  ```

- **A throwaway irin.** `irin --backend headless` runs a session with no screen, for trying
  things out; its README section explains capturing it with `grim` and driving it with
  `irin msg pointer …` and `key …`. Give it its own `XDG_CONFIG_HOME`, `XDG_STATE_HOME`,
  `XDG_CACHE_HOME` and `XDG_DATA_HOME`, as **absolute** paths: relative ones are ignored, and the
  test session would use your real settings and notifications.

## Versions

The protocol is version 1: `api` in `hello`, `init` and `plugin.toml`. Newer versions of irin
add messages, fields and node types without breaking older plugins. On both sides, unknown
messages are ignored, unknown fields are left out, and unknown node types take no space, so a
plugin written for a newer irin still works on an older one, minus what that one doesn't
know.

## More examples

**POSIX shell with `jq`**: a widget showing the load average, every 5 seconds.

```sh
#!/bin/sh
# plugin.toml: exec = "./load"
echo '{"type":"hello","api":1,"title":"Load","widgets":[{"id":"load","title":"Load average"}]}'
while :; do
    load=$(cut -d' ' -f1 /proc/loadavg)
    jq -cn --arg t "$load" '{type:"widget",id:"load",view:{glyph:"󰊚",text:$t,reserve:"00.00"}}'
    sleep 5
done
```

(`jq -c` writes one line and the shell's output to the pipe isn't held back, but a plugin like
this never reads its input: fine for a widget, not for a page.)

**Python, a notification with buttons and its events**:

```python
#!/usr/bin/env python3
import json, sys

def send(message):
    print(json.dumps(message), flush=True)

send({"type": "hello", "api": 1, "title": "Backups"})
send({"type": "notify", "id": "backup", "summary": "Back up now?", "mode": "stationary",
      "actions": [{"id": "yes", "label": "Back up", "color": "primary"}, {"id": "no", "label": "Not today"}]})
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "notification" and message["event"]["kind"] == "action":
        if message["event"]["action"] == "yes":
            send({"type": "notify", "id": "backup", "summary": "Backing up…", "progress": 0, "mode": "stationary"})
    elif message["type"] == "shutdown":
        break
```

The full tour, with every widget, node and notification kind, is
[`examples/plugins/demo/demo`](../examples/plugins/demo/demo):

```sh
ln -s ~/code/irin/examples/plugins/demo ~/.local/share/irin/plugins/demo
```
