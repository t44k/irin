# lebedia plugins

Every hub page and menu island widget (lebmenu) comes from a plugin. The built-in ones (home,
power, Wi-Fi, Bluetooth, media, weather, settings, …) are part of lebedia; external ones are
programs you write in any language. They talk to lebedia with **JSON lines**: one JSON object
per line, on the plugin's stdin and stdout. stderr goes to lebedia's log.

A plugin runs as its own process, started with the session and stopped with it. If it exits,
lebedia starts it again after 1 s, 2 s, 4 s… (up to a minute). It can't freeze or crash the
compositor.

## Enabling one

```toml
[plugins.fans]
exec = "~/code/lebedia/examples/plugins/fan-speed"
# enabled = false        # keep it configured but stopped
units = "krpm"           # anything else is passed to the plugin as its settings
```

The table name (`fans`) is the plugin's id. Its widgets are named `<id>:<widget>` in the
`[menu]` lanes, e.g. `top = ["workspace", "fans:rpm"]`, or pick them in Settings.

The program runs through `/bin/sh -c "exec …"` with the session environment
(`WAYLAND_DISPLAY`, `LEBEDIA_SOCKET`, so it can call `lebedia msg …` itself) and
`LEBEDIA_PLUGIN=<id>`.

## From the plugin

| Message | Meaning |
|---|---|
| `{"type":"hello","api":1,"title":"Fans","glyph":"󰈐","widgets":[{"id":"rpm","title":"Fan speed"}],"page":true}` | Who it is: send this first. `page` gives it a tab in the hub. |
| `{"type":"widget","id":"rpm","view":{"glyph":"󰈐","text":"2.1k","progress":40,"color":"error","bar":"primary","boxed":false,"reserve":"8.8k"}}` | A widget's look (all fields optional). `reserve` is the widest text you expect: its width is kept so other widgets don't shift (numbers are also kept at their widest seen width). `"view":null` hides it. |
| `{"type":"tool","id":"boost","view":{"glyph":"󰓅","active":true,"badge":"2"}}` | A toolbar button's look: lit when `active`, with a small `badge`. `"view":null` hides it. Declare buttons in `hello` as `"tools":[{"id":"boost","title":"Boost","glyph":"󰓅"}]`; they're named `<id>:<tool>` in `[menu] toolbar`. |
| `{"type":"flash","id":"rpm"}` | Shows the widget across the row under the clock for a moment. |
| `{"type":"page","node":{…}}` | Its page, as a node tree (below); `null` clears it. |
| `{"type":"tile","node":{…}}` | A tile for the home page (usually a `tile` node). |
| `{"type":"log","level":"info","message":"…"}` | Into lebedia's log (`info`, `warn`, `error`). |

Colors are theme role names (`primary`, `on_surface`, `tertiary`, `error`, …), optionally with
an alpha (`on_surface/0.5`), or `#rrggbb`.

## To the plugin

| Message | When |
|---|---|
| `{"type":"init","api":1,"id":"fans","settings":{…},"theme":{"mode":"dark","colors":{"primary":"#ffb4ab",…}}}` | Right after start. |
| `{"type":"settings","settings":{…}}` | Its `[plugins.<id>]` table changed. |
| `{"type":"theme","theme":{…}}` | The palette changed (a new wallpaper). |
| `{"type":"visible","page":true}` | Its page was shown (or hidden): a good time to start or stop work. |
| `{"type":"event","id":"units","event":{"kind":"select","index":1}}` | Something happened on its page. |
| `{"type":"ipc","args":["…"]}` | `lebedia msg plugin <id> …` was run. |
| `{"type":"event","id":"tool:boost","event":{"kind":"click","button":272}}` | One of its toolbar buttons was clicked (272 left, 273 right, 274 middle). |
| `{"type":"shutdown"}` | It's about to be stopped. |

Event kinds: `click`, `toggle` (`value`), `select` (`index`), `slide` (`value` 0..1, `done`),
`step` (`delta` ±1), `item` (`key`, with the list's id as `id`), `submit` (`text`).

## Nodes

A tree of objects tagged by `"type"`. Interactive nodes have an `id`, which comes back in
events.

| Type | Fields |
|---|---|
| `column`, `row` | `children`, `gap`, `align` (`start`, `center`, `end`) |
| `grid` | `columns`, `children`, `gap` |
| `card` | `child`, `fill`, `padding` |
| `scroll` | `id`, `max_height`, `child` |
| `strip` | `id`, `cell` (each child's width), `children`, `gap`: one row scrolled sideways (a swipe, or the wheel over it) when they don't fit |
| `label` | `text`, `style` (`body`, `title`, `dim`, `small`, `big`), `color`, `wrap` |
| `glyph` | `glyph` (a Nerd Font icon), `size`, `color` |
| `image` | `src` (`file:<path>`, `icon:<name>`, `url:<https…>`), `size`, `round` |
| `button` | `id`, `label`, `glyph`, `variant` (`normal`, `primary`, `danger`, `ghost`), `vertical`, `enabled`, `submit` (an input id to submit) |
| `tile` | `id`, `glyph`, `label`, `detail`, `active` |
| `toggle` | `id`, `label`, `value`, `enabled` |
| `segmented` | `id`, `options`, `selected` |
| `slider` | `id`, `value` (0..1), `glyph`, `label` |
| `stepper` | `id`, `label`, `value` |
| `progress` | `value` (0..1), `color` |
| `list` | `id`, `items`: `key`, `title`, `subtitle`, `glyph`, `trailing`, `active`, `expanded` (a node shown under the row) |
| `input` | `id`, `placeholder`, `secret` |
| `separator`, `spacer` | `spacer` takes `size`; without one it fills a row |

Unknown types render as nothing, so newer plugins degrade gracefully.

## Limits

A line may be up to 256 KiB, a page up to 2,000 nodes and 32 levels deep; a plugin may send
about 30 messages a second. Anything beyond that is dropped (and logged).

## Example

[`examples/plugins/fan-speed`](../examples/plugins/fan-speed) (Python, standard library only)
shows the fan speed from hwmon in the menu island and lists the fans on its page.
