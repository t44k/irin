# oppas plugins

Every hub page and menu island widget comes from a plugin. The built-in ones (home, power,
Wi-Fi, Bluetooth, media, weather, notifications, settings…) are part of oppas. **External
plugins** are programs that add their own: widgets in the menu island, toolbar buttons, a page
in the hub, a tile on its home page, and notifications (with buttons in colours of their own,
progress bars, timers that count down in place).

Writing one? See [plugin-development.md](plugin-development.md), the complete guide.

## Installing one

A plugin is a folder with a `plugin.toml` in it. Put the folder (or a link to it) in the
plugins folder, `~/.local/share/oppas/plugins` (`$XDG_DATA_HOME/oppas/plugins`):

```sh
mkdir -p ~/.local/share/oppas/plugins
cp -r ~/Downloads/some-plugin ~/.local/share/oppas/plugins/
# or, to follow a checkout:
ln -s ~/code/oppas/examples/plugins/fans ~/.local/share/oppas/plugins/fans
```

The folder's name is the plugin's id.

Then open the hub's **Settings** (Mod+Z): **Plugins** lists every plugin found. A new one is
**off**: nothing dropped into the folder runs until you switch it on. Its switch writes its
table into `config.toml`:

```toml
[plugins.fans]
enabled = true          # false: installed but stopped
units = "krpm"          # anything else is the plugin's own settings
```

Once it runs, its widgets appear in Settings' **Menu island** rows (named `<plugin>:<widget>`
in `[menu]`, e.g. `top = ["workspace", "fans:rpm"]`), its toolbar buttons in the **Toolbar**
rows, and its page as a tab in the hub. **Open folder** under Plugins opens the plugins folder.

To uninstall one, delete its folder (its `[plugins.<id>]` table can stay, or go too).

## Its settings

What a plugin can be told is up to the plugin (see its own documentation): any keys in its
`[plugins.<id>]` table besides `enabled` (and `exec`) are handed to it, over the defaults its
`plugin.toml` gives, and again whenever `config.toml` is saved.

## Its notifications

A plugin's notifications are like any app's: the gear on one picks how its notifications show
(muted, for a moment, under the bell, or until dismissed), and `[[notifications.app]]` entries
and `[[notifications.rule]]` rules match it by its id:

```toml
[[notifications.app]]
match = "fans"
mode = "temporary"
```

## Running one without the folder

A table with its own `exec` runs a program straight from the config, wherever it is:

```toml
[plugins.fans]
exec = "~/code/oppas/examples/plugins/fans/fan-speed"
```

An `exec` there also wins over an installed plugin of the same id.

## When one doesn't work

- **Settings → Plugins** says what each plugin is doing; for one that isn't running, why (how
  it exited, and the last line it wrote), or what's wrong with its `plugin.toml`.
- `oppas msg plugins` says the same as JSON.
- Everything a plugin writes to its stderr is in oppas's log, as `plugin <id>: …`.
- A plugin that exits is started again after 1 s, then 2, 4… up to a minute between tries. It
  runs as its own process, so it can't freeze or crash the session.

## Examples

- [`examples/plugins/fans`](../examples/plugins/fans): the fastest fan's speed from hwmon in the
  menu island, and every fan on its page (an example now: the System page shows the fans, with a
  built-in `fans` widget).
- [`examples/plugins/demo`](../examples/plugins/demo): everything a plugin can do: widgets, a
  toolbar button, a page with every kind of node, and every kind of notification (try its
  tea timer).
- [`examples/plugins/desk`](../examples/plugins/desk): an IKEA IDÅSEN / Linak standing desk
  over Bluetooth (through the `idasen` Python package): sit and stand from the island, the
  toolbar or its page, and switching automatically while you're at the desk, with a countdown
  notification you can cancel and a Stop button while it moves.
- [`examples/plugins/ai-usage`](../examples/plugins/ai-usage): Claude Code, Codex and
  OpenRouter limits and balances for any number of accounts, listed in
  `~/.config/oppas/ai-usage.toml` (see its `ai-usage.example.toml`); an icon in the island,
  orange or red, only when one is about to run out, and every source on its page. Claude's
  limit windows come from its `statusline.py`, set as Claude Code's status line.
