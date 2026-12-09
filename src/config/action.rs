//! The action grammar shared by binds, gestures and `rini msg`.

use anyhow::{Context, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn parse(s: &str) -> anyhow::Result<Self> {
        Ok(match s {
            "left" | "l" => Direction::Left,
            "right" | "r" => Direction::Right,
            "up" | "u" => Direction::Up,
            "down" | "d" => Direction::Down,
            _ => bail!("expected left/right/up/down, got `{s}`"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTarget {
    Index(u32),
    Next,
    Prev,
    /// The workspace that was active before the current one on this output.
    Back,
}

impl WorkspaceTarget {
    fn parse(s: &str) -> anyhow::Result<Self> {
        Ok(match s {
            "next" | "+1" => WorkspaceTarget::Next,
            "prev" | "previous" | "-1" => WorkspaceTarget::Prev,
            "back" => WorkspaceTarget::Back,
            n => {
                let index: u32 = n.parse().with_context(|| format!("bad workspace `{n}`"))?;
                if index == 0 {
                    bail!("workspaces are numbered from 1");
                }
                WorkspaceTarget::Index(index)
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    Dir(Direction),
    Next,
    Name(String),
}

impl OutputTarget {
    fn parse(s: &str) -> anyhow::Result<Self> {
        if s == "next" {
            return Ok(OutputTarget::Next);
        }
        Ok(match Direction::parse(s) {
            Ok(dir) => OutputTarget::Dir(dir),
            Err(_) => OutputTarget::Name(s.to_string()),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageCmd {
    CycleNext,
    CyclePrev,
    ToggleLast,
    /// 1-based position in the rail (pinned boards first).
    Select(usize),
    /// Pins the board up to every workspace's rail, unpins it, or (`None`) toggles.
    Pin(Option<bool>),
    /// A new empty board right after the current one, brought up (it goes again once it's left
    /// empty).
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupCmd {
    /// Turn the focused tile into a group, or take the focused window out of its group.
    Toggle,
    /// Split the focused tile's group into one tile per window.
    Dissolve,
    /// Take the focused window out of its group (to that side of it).
    Pop(Option<Direction>),
    Next,
    Prev,
    /// Move the focused window into the group of the neighbouring tile.
    Add(Direction),
    /// `group <dir>`: out of its group to that side, or (not in one) into the neighbour's.
    Side(Direction),
}

/// `expand <dir>|commit|cancel`: grows the focused tile's cover over its neighbours, a step at
/// a time; letting go of the keys (or `commit`) applies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpandCmd {
    Dir(Direction),
    Commit,
    Cancel,
}

/// What `place …` does: chooses where the next window opens next to the focused tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceCmd {
    /// On that side: halving the tile, or (asked again) sharing with the neighbour that way.
    Side(Direction),
    /// Back to the automatic split.
    Clear,
    /// Keeps the indicator up without the modifiers held (or stops).
    Show,
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetTarget {
    /// 1-based position in the strip; past the end means the empty set.
    Index(usize),
    Next,
    Prev,
    New,
}

/// Volume, microphone and brightness changes; steps are percentage points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAction {
    Volume(i32),
    VolumeMute,
    MicMute,
    Brightness(i32),
    /// Absolute levels in percent (the panel's sliders).
    SetVolume(u8),
    SetBrightness(u8),
    /// Reads the current levels without showing them.
    Read,
    /// Reads the sound outputs and inputs (the mixer on the media page).
    Devices,
    /// Makes a device (its PipeWire id) the default output or input.
    DefaultDevice(u32),
    /// A device's volume in percent.
    DeviceVolume(u32, u8),
    DeviceMute(u32),
    /// What apps do with sound and the camera (playing, recording, a call), for idle: not
    /// from binds.
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Cut,
    Paste,
}

/// The Alt+Tab switcher: every window, the most recently used on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitcherCmd {
    /// Opens it on the window used before this one, or moves on to an older one.
    Next,
    /// Opens it on the oldest window, or moves back to a newer one.
    Prev,
    /// Goes to the selected window.
    Commit,
    Cancel,
}

/// The Super+Tab overview: a column of boards per workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewCmd {
    /// Opens it, or moves to the next workspace's column.
    Next,
    /// Opens it, or moves to the previous workspace's column.
    Prev,
    /// The board above in the selected column.
    Up,
    /// The board below in the selected column.
    Down,
    Left,
    Right,
    /// Brings up the selected board.
    Commit,
    Cancel,
}

/// The share picker (`rini share-pick`): the screens and windows a screencast can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareCmd {
    /// The next or previous one, going round.
    Next,
    Prev,
    Left,
    Right,
    /// From the screens to the windows and between rows of windows.
    Up,
    Down,
    /// Shares the selected one.
    Commit,
    Cancel,
}

/// `quit [ask|now|cancel]`: leaving rini, after a yes to "Quit rini?" (`now`: at once).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitCmd {
    Ask,
    Now,
    /// The question answered no.
    Cancel,
}

/// `opacity down|up|set <percent>|reset`: how see-through the focused floating window is while
/// it isn't focused.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OpacityCmd {
    /// 10% more see-through.
    Down,
    /// 10% less.
    Up,
    /// From 0 to 1.
    Set(f32),
    Reset,
}

/// `keyboard-layout next|prev|<n>`: the keyboard's layouts (`[input.keyboard] layout = "us,hu"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutCmd {
    Next,
    Prev,
    /// From 0 (`keyboard-layout 1` is the first).
    Index(u32),
}

/// `kbd-backlight up|down|toggle|set <n>`: the keyboard's backlight, a level at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacklightCmd {
    Up,
    Down,
    /// Off, or back to the last level it had (the brightest if it had none).
    Toggle,
    Set(i32),
}

/// The keys sheet (Mod+/): every bind, over the blurred screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeysCmd {
    Toggle,
    Open,
    Close,
}

/// A key as from a keyboard, through the binds like a real one (for testing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCmd {
    Press,
    Release,
    /// Pressed and released.
    Tap,
}

/// A finger as from a touchscreen, at global logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchCmd {
    Tap(f64, f64),
    Down(u32, f64, f64),
    Move(u32, f64, f64),
    Up(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NightCmd {
    /// On or off by hand (`None`: the other way from now).
    Set(Option<bool>),
    /// Back to the schedule.
    Auto,
    /// Every monitor at this warmth (kelvin) for now, or not.
    Preview(Option<u32>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    On,
    Off,
    Toggle,
}

impl Toggle {
    fn parse(s: Option<&str>) -> anyhow::Result<Self> {
        Ok(match s {
            None | Some("toggle") => Toggle::Toggle,
            Some("on") => Toggle::On,
            Some("off") => Toggle::Off,
            Some(other) => bail!("expected on/off/toggle, got `{other}`"),
        })
    }
}

/// A copy in the clipboard history: the n-th newest (from 1), or by id.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClipRef {
    Nth(usize),
    Id(u64),
}

/// What `clipboard …` does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClipAction {
    /// Puts it on the clipboard again.
    Copy(ClipRef),
    /// Puts it on the clipboard and pastes it into the focused window.
    Paste(ClipRef),
    Remove(ClipRef),
    Clear,
    /// The history under the menubar, chosen from with the keys (`clipboard pick …`).
    Pick(PickCmd),
}

/// What `clipboard pick …` does: the list of copies under the menubar that has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickCmd {
    Toggle,
    Close,
    /// The newer (up) or older (down) copy.
    Up,
    Down,
    /// Puts the chosen copy on the clipboard.
    Select,
    /// Puts it on the clipboard and pastes it.
    Paste,
    /// Takes the chosen copy out of the history (and off the clipboard).
    Remove,
}

/// What `notifications …` does.
#[derive(Debug, Clone, PartialEq)]
pub enum NotifyAction {
    /// Do not disturb: on, off, or (`None`) the other way.
    Dnd(Option<bool>),
    /// Every live notification (or one app's) into the history.
    Clear(Option<String>),
    /// The waiting ones (all, or one app's) read: into the history; stationary ones stay.
    MarkRead(Option<String>),
    /// The newest pop-up, or the notification with this id.
    Dismiss(Option<u32>),
    /// Picks an action ("default" is the notification itself).
    Invoke(u32, String),
    /// An answer typed in place.
    Reply(u32, crate::secret::Secret),
    /// The next page of the history, from disk.
    HistoryMore,
    /// Deletes the history, on disk too.
    ClearHistory,
    /// An app's notifications delivered this way from now on (`[[notifications.app]]`).
    SetMode(String, crate::services::state::NotifyMode),
    TakeOver,
    /// The waiting notifications under the island, chosen from with the keys (Mod+N).
    Pick(NotifyPickCmd),
}

/// What `notifications pick …` does: the list of waiting notifications under the island that
/// has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyPickCmd {
    Toggle,
    Close,
    /// The newer (up) or older (down) notification.
    Up,
    Down,
    /// The chosen notification's choice before or after: open, its buttons, reply, dismiss.
    Left,
    Right,
    /// Does the choice.
    Select,
    Dismiss,
}

/// What `screenshot` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotTarget {
    /// The focused screen.
    Screen,
    /// A region picked with slurp.
    Region,
    /// Every screen.
    All,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Spawn(String),
    /// `screenshot [screen|region|all] [edit]`: saved and copied, or with `edit` handed to
    /// `[screenshot] editor`.
    Screenshot { target: ShotTarget, edit: bool },
    /// `screenshot thaw`: the screens held still for a screenshot move again (the screenshot
    /// command sends it once grim is done).
    ScreenshotThaw,
    /// The focused window, or the one with this id (as `rini msg windows` lists them).
    Close(Option<u64>),
    Quit(QuitCmd),
    Reload,
    Focus(Direction),
    /// `focus-or-set up|down`: the tile that way, or past the set's edge the set that way.
    FocusOrSet(Direction),
    /// `move-or-board up|down`: the tile swapped that way, or past the board's edge the window
    /// moved to the board that way.
    MoveOrBoard(Direction),
    /// `rail full|compact|hidden|cycle`: how the menu island and rail show on the active output
    /// (`None` cycles).
    Rail(Option<crate::config::RailMode>),
    FocusNext,
    FocusPrev,
    Move(Direction),
    Resize { dir: Direction, px: i32 },
    ToggleSplit,
    Layout(String),
    Group(GroupCmd),
    /// `place <dir>|clear`: where the next window opens next to the focused tile.
    Place(PlaceCmd),
    /// `expand <dir>|commit|cancel`: the focused tile over its neighbours.
    Expand(ExpandCmd),
    MoveToSet { target: SetTarget, silent: bool },
    /// Moves the staged set up or down in the strip.
    SetMove(Direction),
    /// Moves the workspace shown one place on (`true`) or back among the others: it swaps numbers
    /// with the one there.
    WorkspaceMove(bool),
    Workspace(WorkspaceTarget),
    MoveToWorkspace { target: WorkspaceTarget, silent: bool },
    ToggleSpecial(String),
    MoveToSpecial(String),
    Stage(StageCmd),
    Fullscreen,
    Maximize,
    ToggleFloating,
    /// Keeps the window on top of every set and workspace (or stops).
    Pin,
    FocusOutput(OutputTarget),
    MoveToOutput(OutputTarget),
    SendShortcut(Shortcut),
    Dpms(Toggle),
    /// Locks the session with the built-in lock screen.
    Lock,
    Media(MediaAction),
    /// rinilaunch: `launcher [toggle|open|close|type <text>]`.
    Launcher(crate::ui::launcher::LauncherCmd),
    /// The control center: `menu [toggle|open|close] [page]`, `menu press <region>`, `menu type <text>`.
    Menu(crate::rinimenu::panel::MenuCmd),
    /// `keep-awake off|monitors|machine|lid|cycle` (`None` cycles).
    KeepAwake(Option<crate::power::KeepAwake>),
    /// `session lock|logout|suspend|reboot|poweroff`.
    Session(crate::power::session::SessionAction),
    /// `power-profile <name>|cycle` (`None` cycles).
    PowerProfile(Option<String>),
    /// `lid open|close`: acts as if the lid moved (for testing).
    Lid(bool),
    /// `pointer move <x> <y>` (global logical) or `pointer click [left|right|middle]`: acts
    /// as the mouse would (for testing).
    PointerMove(f64, f64),
    PointerClick(u32),
    /// `pointer press|release [left|right|middle]`: half a click, for dragging in tests.
    PointerButton(u32, bool),
    /// `pointer scroll <dx> <dy>`: a mouse wheel's turn over the hub, for tests.
    PointerScroll(f64, f64),
    /// `touch tap <x> <y>`, `touch down|move <slot> <x> <y>`, `touch up <slot>`: acts as a
    /// touchscreen would (for testing).
    Touch(TouchCmd),
    /// `key press|release|tap <keysym>`: acts as the keyboard would, binds and all (for
    /// testing).
    Key(KeyCmd, smithay::input::keyboard::Keysym),
    /// `switcher next|prev|commit|cancel`: the Alt+Tab list of windows.
    Switcher(SwitcherCmd),
    /// `overview [next|prev|up|down|left|right|commit|cancel]`: the Super+Tab overview of
    /// every workspace's boards.
    Overview(OverviewCmd),
    /// The share picker, while it's open.
    Share(ShareCmd),
    /// `keys [toggle|open|close]`: the keys sheet, every bind sorted and said in words.
    Keys(KeysCmd),
    KeyboardLayout(LayoutCmd),
    Opacity(OpacityCmd),
    /// The window settings view for the focused window (Mod+I), or closing it.
    WindowSettings,
    KbdBacklight(BacklightCmd),
    /// `night on|off|toggle|auto` (by hand until the schedule next changes; `auto` goes back to
    /// it), or `night preview <kelvin|off>` (every monitor at that warmth for now).
    Night(NightCmd),
    /// `notifications dnd [on|off|toggle]`, `clear`, `dismiss [id]`, `invoke <id> [action]`,
    /// `take-over`.
    Notifications(NotifyAction),
    /// `clipboard copy|paste|remove [n]` (the n-th newest copy, 1 by default) or `clipboard clear`.
    Clipboard(ClipAction),
    /// `player play-pause|play|pause|next|previous|stop`: the active media player.
    Player(crate::services::PlayerCmd),
    /// `weather refresh`, or `weather place <name>` to look a place up and use it.
    Weather(Option<String>),
    /// `plugin <id> <args…>`: hands the words to an external plugin.
    Plugin(String, Vec<String>),
    /// Interactive move of the window under the pointer (mouse binds only).
    MoveWindow,
    /// Interactive resize of the window under the pointer (mouse binds only).
    ResizeWindow,
}

pub const DEFAULT_SPECIAL: &str = "special";

impl Action {
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        let s = s.trim();
        let (verb, rest) = match s.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (s, ""),
        };
        let args: Vec<&str> = rest.split_whitespace().collect();
        let arg = |i: usize| args.get(i).copied();
        let need = |i: usize| -> anyhow::Result<&str> {
            arg(i).with_context(|| format!("`{verb}` needs an argument"))
        };
        let no_args = || -> anyhow::Result<()> {
            if !args.is_empty() {
                bail!("`{verb}` takes no arguments");
            }
            Ok(())
        };

        let action = match verb {
            "spawn" | "exec" => {
                if rest.is_empty() {
                    bail!("`spawn` needs a command");
                }
                Action::Spawn(rest.to_string())
            }
            "close" | "killactive" => {
                if args.len() > 1 {
                    bail!("`close` takes at most a window id");
                }
                Action::Close(match arg(0) {
                    Some(id) => Some(id.parse().with_context(|| format!("`{id}` is not a window id"))?),
                    None => None,
                })
            }
            "quit" | "exit" => Action::Quit(match arg(0) {
                None | Some("ask") => QuitCmd::Ask,
                Some("now") => QuitCmd::Now,
                Some("cancel") => QuitCmd::Cancel,
                Some(other) => bail!("`quit` takes ask, now or cancel, not `{other}`"),
            }),
            "screenshot" if args.first() == Some(&"thaw") => Action::ScreenshotThaw,
            "screenshot" => {
                let (mut target, mut edit) = (ShotTarget::Screen, false);
                for arg in &args {
                    match *arg {
                        "screen" | "output" => target = ShotTarget::Screen,
                        "region" | "area" => target = ShotTarget::Region,
                        "all" => target = ShotTarget::All,
                        "edit" => edit = true,
                        other => bail!("`screenshot` takes screen, region or all, and edit (not `{other}`)"),
                    }
                }
                Action::Screenshot { target, edit }
            }
            "reload" => {
                no_args()?;
                Action::Reload
            }
            "focus" => match need(0)? {
                "next" => Action::FocusNext,
                "prev" | "previous" => Action::FocusPrev,
                dir => Action::Focus(Direction::parse(dir)?),
            },
            "focus-or-board" | "focus-or-set" => match Direction::parse(need(0)?)? {
                dir @ (Direction::Up | Direction::Down) => Action::FocusOrSet(dir),
                _ => bail!("`{verb}` goes up or down (the rail's boards are stacked)"),
            },
            "rail" | "island" => Action::Rail(match arg(0).unwrap_or("cycle") {
                "cycle" | "next" => None,
                mode => Some(crate::config::RailMode::parse(mode).with_context(|| format!("`{verb}` takes full, compact, hidden or cycle, not `{mode}`"))?),
            }),
            "move-or-board" | "move-or-set" => match Direction::parse(need(0)?)? {
                dir @ (Direction::Up | Direction::Down) => Action::MoveOrBoard(dir),
                _ => bail!("`{verb}` goes up or down (the rail's boards are stacked)"),
            },
            "move" => Action::Move(Direction::parse(need(0)?)?),
            "resize" => {
                let dir = Direction::parse(need(0)?)?;
                let px = match arg(1) {
                    Some(px) => px.parse().with_context(|| format!("bad resize amount `{px}`"))?,
                    None => 40,
                };
                Action::Resize { dir, px }
            }
            "toggle-split" | "togglesplit" => {
                no_args()?;
                Action::ToggleSplit
            }
            "layout" => {
                let name = need(0)?;
                if !crate::layout::tiling::known_tiling(name) {
                    bail!("unknown layout `{name}` (known: dwindle)");
                }
                Action::Layout(name.to_string())
            }
            "group" => Action::Group(match need(0)? {
                "toggle" => GroupCmd::Toggle,
                "dissolve" | "ungroup" => GroupCmd::Dissolve,
                "pop" => GroupCmd::Pop(arg(1).map(Direction::parse).transpose()?),
                "next" => GroupCmd::Next,
                "prev" | "previous" => GroupCmd::Prev,
                "add" => GroupCmd::Add(Direction::parse(need(1)?)?),
                other => GroupCmd::Side(Direction::parse(other).map_err(|_| {
                    anyhow::anyhow!("unknown group command `{other}` (toggle, dissolve, pop [dir], next, prev, add <dir>, <dir>)")
                })?),
            }),
            "expand" => Action::Expand(match need(0)? {
                "commit" | "apply" => ExpandCmd::Commit,
                "cancel" => ExpandCmd::Cancel,
                dir => ExpandCmd::Dir(Direction::parse(dir)?),
            }),
            "place" => {
                if args.len() > 1 {
                    bail!("`place` takes one argument");
                }
                Action::Place(match need(0)? {
                    "clear" | "auto" => PlaceCmd::Clear,
                    "show" => PlaceCmd::Show,
                    "hide" => PlaceCmd::Hide,
                    dir => PlaceCmd::Side(Direction::parse(dir)?),
                })
            }
            "move-to-board" | "move-to-set" => {
                let target = match need(0)? {
                    "next" => SetTarget::Next,
                    "prev" | "previous" => SetTarget::Prev,
                    "new" => SetTarget::New,
                    n => {
                        let n: usize = n.parse().with_context(|| format!("bad board `{n}`"))?;
                        if n == 0 {
                            bail!("board positions start at 1");
                        }
                        SetTarget::Index(n)
                    }
                };
                let silent = match arg(1) {
                    None => false,
                    Some("silent") => true,
                    Some(other) => bail!("unexpected `{other}`, did you mean `silent`?"),
                };
                Action::MoveToSet { target, silent }
            }
            "board-move" | "set-move" => match Direction::parse(need(0)?)? {
                dir @ (Direction::Up | Direction::Down) => Action::SetMove(dir),
                _ => bail!("`{verb}` takes up or down"),
            },
            "workspace" => Action::Workspace(WorkspaceTarget::parse(need(0)?)?),
            "workspace-move" => Action::WorkspaceMove(match need(0)? {
                "next" | "+1" | "right" | "down" => true,
                "prev" | "previous" | "-1" | "left" | "up" => false,
                other => bail!("`workspace-move` takes next or prev, not `{other}`"),
            }),
            "move-to-workspace" => {
                let target = WorkspaceTarget::parse(need(0)?)?;
                let silent = match arg(1) {
                    None => false,
                    Some("silent") => true,
                    Some(other) => bail!("unexpected `{other}`, did you mean `silent`?"),
                };
                Action::MoveToWorkspace { target, silent }
            }
            // The scratchboard is the default special workspace.
            "toggle-scratchboard" | "toggle-special" => Action::ToggleSpecial(arg(0).unwrap_or(DEFAULT_SPECIAL).to_string()),
            "move-to-scratchboard" | "move-to-special" => Action::MoveToSpecial(arg(0).unwrap_or(DEFAULT_SPECIAL).to_string()),
            // `stage` is the old name.
            "board" | "stage" => Action::Stage(match need(0)? {
                "cycle-next" | "cyclenext" | "next" => StageCmd::CycleNext,
                "cycle-prev" | "cycleprev" | "prev" => StageCmd::CyclePrev,
                "toggle-last" | "togglelast" | "last" => StageCmd::ToggleLast,
                "select" => {
                    let n: usize = need(1)?.parse().with_context(|| format!("`{verb} select` needs a number"))?;
                    if n == 0 {
                        bail!("board positions start at 1");
                    }
                    StageCmd::Select(n)
                }
                "pin" => StageCmd::Pin(Some(true)),
                "unpin" => StageCmd::Pin(Some(false)),
                "toggle-pin" => StageCmd::Pin(None),
                "new" => StageCmd::New,
                other => bail!("unknown `{verb}` command `{other}` (next, prev, toggle-last, select N, new, pin, unpin, toggle-pin)"),
            }),
            "fullscreen" => {
                no_args()?;
                Action::Fullscreen
            }
            "maximize" => {
                no_args()?;
                Action::Maximize
            }
            "toggle-floating" | "float" => {
                no_args()?;
                Action::ToggleFloating
            }
            "pin" => {
                no_args()?;
                Action::Pin
            }
            "focus-output" => Action::FocusOutput(OutputTarget::parse(need(0)?)?),
            "move-to-output" => Action::MoveToOutput(OutputTarget::parse(need(0)?)?),
            "send-shortcut" => Action::SendShortcut(match need(0)? {
                "copy" => Shortcut::Copy,
                "cut" => Shortcut::Cut,
                "paste" => Shortcut::Paste,
                other => bail!("unknown shortcut `{other}` (copy, cut or paste)"),
            }),
            "dpms" => Action::Dpms(Toggle::parse(arg(0))?),
            "volume" | "brightness" | "mic-mute" => {
                let step = |i: usize| -> anyhow::Result<i32> {
                    match arg(i) {
                        None => Ok(5),
                        Some(n) => match n.trim_end_matches('%').parse::<i32>() {
                            Ok(n) if (1..=100).contains(&n) => Ok(n),
                            _ => bail!("bad step `{n}` (1 to 100)"),
                        },
                    }
                };
                let level = || -> anyhow::Result<u8> {
                    let n = arg(1).context("expected a level in percent")?;
                    match n.trim_end_matches('%').parse::<u8>() {
                        Ok(n) if n <= 100 => Ok(n),
                        _ => bail!("bad level `{n}` (0 to 100)"),
                    }
                };
                Action::Media(match (verb, arg(0)) {
                    ("volume", Some("set")) => MediaAction::SetVolume(level()?),
                    ("brightness", Some("set")) => MediaAction::SetBrightness(level()?),
                    ("volume", Some("up")) => MediaAction::Volume(step(1)?),
                    ("volume", Some("down")) => MediaAction::Volume(-step(1)?),
                    ("volume", Some("mute")) => MediaAction::VolumeMute,
                    ("brightness", Some("up")) => MediaAction::Brightness(step(1)?),
                    ("brightness", Some("down")) => MediaAction::Brightness(-step(1)?),
                    ("mic-mute", None) => MediaAction::MicMute,
                    ("mic-mute", Some(_)) => bail!("`mic-mute` takes no arguments"),
                    ("volume", _) => bail!("`volume` takes up [step], down [step], set <percent> or mute"),
                    _ => bail!("`brightness` takes up [step], down [step] or set <percent>"),
                })
            }
            "lock" => {
                no_args()?;
                Action::Lock
            }
            "launcher" => {
                use crate::ui::launcher::LauncherCmd;
                Action::Launcher(match arg(0) {
                    None | Some("toggle") => LauncherCmd::Toggle,
                    Some("open") => LauncherCmd::Open,
                    Some("close") => LauncherCmd::Close,
                    Some("type") => LauncherCmd::Type(rest["type".len()..].trim_start().to_string()),
                    Some(other) => bail!("unknown launcher command `{other}` (toggle, open, close, type <text>)"),
                })
            }
            // The hub (`menu` is the old name).
            "hub" | "menu" => {
                use crate::rinimenu::panel::MenuCmd;
                let page = || arg(1).map(str::to_string);
                Action::Menu(match arg(0) {
                    None => MenuCmd::Toggle(None),
                    Some("toggle") => MenuCmd::Toggle(page()),
                    Some("open") => match arg(2) {
                        Some(at) => MenuCmd::OpenAt(arg(1).unwrap_or_default().to_string(), at.to_string()),
                        None => MenuCmd::Open(page()),
                    },
                    Some("close") => MenuCmd::Close,
                    Some("press") => MenuCmd::Press(arg(1).with_context(|| format!("`{verb} press` needs a region, see `rini msg panel`"))?.to_string()),
                    Some("type") => MenuCmd::Type(rest["type".len()..].trim_start().to_string()),
                    // `menu wifi` opens that page.
                    Some(page) => MenuCmd::Toggle(Some(page.to_string())),
                })
            }
            "keep-awake" => Action::KeepAwake(match arg(0).context("`keep-awake` takes off, monitors, machine, lid or cycle")? {
                "cycle" => None,
                level => Some(crate::power::KeepAwake::parse(level).with_context(|| {
                    format!("unknown keep-awake level `{level}` (off, monitors, machine, lid or cycle)")
                })?),
            }),
            "session" => {
                let name = arg(0).context("`session` takes lock, logout, suspend, reboot or poweroff")?;
                Action::Session(
                    crate::power::session::SessionAction::parse(name)
                        .with_context(|| format!("unknown session action `{name}` (lock, logout, suspend, reboot or poweroff)"))?,
                )
            }
            "power-profile" => Action::PowerProfile(match arg(0).context("`power-profile` takes a profile name or cycle")? {
                "cycle" => None,
                name => Some(name.to_string()),
            }),
            "player" => {
                use crate::services::PlayerCmd;
                Action::Player(match arg(0) {
                    Some("play-pause") | Some("toggle") => PlayerCmd::PlayPause,
                    Some("play") => PlayerCmd::Play,
                    Some("pause") => PlayerCmd::Pause,
                    Some("next") => PlayerCmd::Next,
                    Some("previous") | Some("prev") => PlayerCmd::Previous,
                    Some("stop") => PlayerCmd::Stop,
                    _ => bail!("`player` takes play-pause, play, pause, next, previous or stop"),
                })
            }
            "plugin" => {
                let id = arg(0).context("`plugin` needs a plugin id")?;
                Action::Plugin(id.to_string(), args[1..].iter().map(|s| s.to_string()).collect())
            }
            "weather" => Action::Weather(match arg(0) {
                Some("refresh") => None,
                Some("place") => {
                    let place = rest["place".len()..].trim();
                    anyhow::ensure!(!place.is_empty(), "`weather place` needs a place");
                    Some(place.to_string())
                }
                _ => bail!("`weather` takes refresh or place <name>"),
            }),
            "lid" => Action::Lid(match arg(0) {
                Some("close") => true,
                Some("open") => false,
                _ => bail!("`lid` takes open or close"),
            }),
            "pointer" => match arg(0) {
                Some("move") => {
                    let coord = |i: usize| -> anyhow::Result<f64> {
                        arg(i).and_then(|v| v.parse().ok()).context("`pointer move` takes x and y")
                    };
                    Action::PointerMove(coord(1)?, coord(2)?)
                }
                Some(verb @ ("click" | "press" | "release")) => {
                    let button = match arg(1).unwrap_or("left") {
                        "left" => 0x110,
                        "right" => 0x111,
                        "middle" => 0x112,
                        other => bail!("`pointer {verb}` takes left, right or middle, not `{other}`"),
                    };
                    match verb {
                        "click" => Action::PointerClick(button),
                        _ => Action::PointerButton(button, verb == "press"),
                    }
                }
                Some("scroll") => {
                    let amount = |i: usize| -> anyhow::Result<f64> {
                        arg(i).and_then(|v| v.parse().ok()).context("`pointer scroll` takes dx and dy")
                    };
                    Action::PointerScroll(amount(1)?, amount(2)?)
                }
                _ => bail!("`pointer` takes move <x> <y>, scroll <dx> <dy>, or click, press or release [left|right|middle]"),
            },
            "touch" => {
                const USAGE: &str = "`touch` takes tap <x> <y>, down <slot> <x> <y>, move <slot> <x> <y> or up <slot>";
                let num = |i: usize| -> anyhow::Result<f64> { arg(i).and_then(|v| v.parse().ok()).context(USAGE) };
                let slot = || -> anyhow::Result<u32> { arg(1).and_then(|v| v.parse().ok()).context(USAGE) };
                Action::Touch(match arg(0) {
                    Some("tap") => TouchCmd::Tap(num(1)?, num(2)?),
                    Some("down") => TouchCmd::Down(slot()?, num(2)?, num(3)?),
                    Some("move") => TouchCmd::Move(slot()?, num(2)?, num(3)?),
                    Some("up") => TouchCmd::Up(slot()?),
                    _ => bail!(USAGE),
                })
            }
            "key" => {
                const USAGE: &str = "`key` takes press, release or tap and a key name (as in binds)";
                let cmd = match arg(0) {
                    Some("press") => KeyCmd::Press,
                    Some("release") => KeyCmd::Release,
                    Some("tap") => KeyCmd::Tap,
                    _ => bail!(USAGE),
                };
                let name = arg(1).context(USAGE)?;
                anyhow::ensure!(args.len() == 2, USAGE);
                let sym = crate::config::keys::keysym_from_name(name).with_context(|| format!("unknown key `{name}`"))?;
                Action::Key(cmd, sym)
            }
            "switcher" => Action::Switcher(match arg(0) {
                Some("next") | None => SwitcherCmd::Next,
                Some("prev") => SwitcherCmd::Prev,
                Some("commit") | Some("accept") => SwitcherCmd::Commit,
                Some("cancel") | Some("close") => SwitcherCmd::Cancel,
                Some(other) => bail!("`switcher` takes next, prev, commit or cancel, not `{other}`"),
            }),
            "overview" => Action::Overview(match arg(0) {
                Some("next") | None => OverviewCmd::Next,
                Some("prev") => OverviewCmd::Prev,
                Some("up") => OverviewCmd::Up,
                Some("down") => OverviewCmd::Down,
                Some("left") => OverviewCmd::Left,
                Some("right") => OverviewCmd::Right,
                Some("commit") | Some("accept") => OverviewCmd::Commit,
                Some("cancel") | Some("close") => OverviewCmd::Cancel,
                Some(other) => bail!("`overview` takes next, prev, up, down, left, right, commit or cancel, not `{other}`"),
            }),
            "share" => Action::Share(match arg(0) {
                Some("next") => ShareCmd::Next,
                Some("prev") => ShareCmd::Prev,
                Some("left") => ShareCmd::Left,
                Some("right") => ShareCmd::Right,
                Some("up") => ShareCmd::Up,
                Some("down") => ShareCmd::Down,
                Some("commit") | Some("accept") => ShareCmd::Commit,
                Some("cancel") | Some("close") => ShareCmd::Cancel,
                other => bail!(
                    "`share` takes next, prev, left, right, up, down, commit or cancel{}",
                    other.map(|o| format!(", not `{o}`")).unwrap_or_default()
                ),
            }),
            "window-settings" | "inspect" => {
                no_args()?;
                Action::WindowSettings
            }
            "opacity" => Action::Opacity(match need(0)? {
                "down" | "less" => OpacityCmd::Down,
                "up" | "more" => OpacityCmd::Up,
                "reset" => OpacityCmd::Reset,
                "set" => {
                    let text = need(1)?.trim_end_matches('%');
                    let percent: f32 = text.parse().with_context(|| format!("`opacity set` takes a percent, not `{text}`"))?;
                    OpacityCmd::Set((percent / 100.0).clamp(0.0, 1.0))
                }
                other => bail!("`opacity` takes down, up, set <percent> or reset, not `{other}`"),
            }),
            "keyboard-layout" => Action::KeyboardLayout(match need(0)? {
                "next" => LayoutCmd::Next,
                "prev" | "previous" => LayoutCmd::Prev,
                n => match n.parse::<u32>() {
                    Ok(n) if n >= 1 => LayoutCmd::Index(n - 1),
                    _ => bail!("`keyboard-layout` takes next, prev or a layout's number (from 1), not `{n}`"),
                },
            }),
            "kbd-backlight" => Action::KbdBacklight(match need(0)? {
                "up" => BacklightCmd::Up,
                "down" => BacklightCmd::Down,
                "toggle" => BacklightCmd::Toggle,
                "set" => BacklightCmd::Set(need(1)?.parse().with_context(|| "`kbd-backlight set` takes a level".to_string())?),
                other => bail!("`kbd-backlight` takes up, down, toggle or set <level>, not `{other}`"),
            }),
            "keys" | "cheatsheet" => Action::Keys(match arg(0) {
                None | Some("toggle") => KeysCmd::Toggle,
                Some("open") => KeysCmd::Open,
                Some("close") | Some("cancel") => KeysCmd::Close,
                Some(other) => bail!("`keys` takes toggle, open or close, not `{other}`"),
            }),
            "night" => Action::Night(match arg(0) {
                Some("on") => NightCmd::Set(Some(true)),
                Some("off") => NightCmd::Set(Some(false)),
                Some("toggle") => NightCmd::Set(None),
                Some("auto") => NightCmd::Auto,
                Some("preview") => NightCmd::Preview(match arg(1) {
                    Some("off") | None => None,
                    Some(k) => Some(
                        k.trim_end_matches(['K', 'k'])
                            .parse::<u32>()
                            .ok()
                            .filter(|k| (1000..=10000).contains(k))
                            .context("`night preview` takes a temperature in kelvin (1500–6500) or off")?,
                    ),
                }),
                Some(other) => bail!("`night` takes on, off, toggle, auto or preview <kelvin|off>, not `{other}`"),
                None => bail!("`night` takes on, off, toggle, auto or preview <kelvin|off>"),
            }),
            "clipboard" => {
                let nth = || -> anyhow::Result<ClipRef> {
                    let n = arg(1).map_or(Ok(1), |n| n.parse::<usize>()).context("`clipboard` takes a position (1 is the newest)")?;
                    Ok(ClipRef::Nth(n))
                };
                Action::Clipboard(match arg(0) {
                    Some("copy") => ClipAction::Copy(nth()?),
                    Some("paste") => ClipAction::Paste(nth()?),
                    Some("remove") => ClipAction::Remove(nth()?),
                    Some("clear") => ClipAction::Clear,
                    Some("pick") => ClipAction::Pick(match arg(1).unwrap_or("toggle") {
                        "toggle" => PickCmd::Toggle,
                        "close" => PickCmd::Close,
                        "up" => PickCmd::Up,
                        "down" => PickCmd::Down,
                        "select" => PickCmd::Select,
                        "paste" => PickCmd::Paste,
                        "remove" => PickCmd::Remove,
                        other => bail!("`clipboard pick` takes toggle, close, up, down, select, paste or remove, not `{other}`"),
                    }),
                    _ => bail!("`clipboard` takes copy, paste, remove, clear or pick"),
                })
            }
            "notifications" => Action::Notifications(match arg(0) {
                Some("dnd") => NotifyAction::Dnd(match arg(1).unwrap_or("toggle") {
                    "on" => Some(true),
                    "off" => Some(false),
                    "toggle" => None,
                    other => bail!("`notifications dnd` takes on, off or toggle, not `{other}`"),
                }),
                Some("clear") => NotifyAction::Clear(arg(1).map(str::to_lowercase)),
                Some("read") => NotifyAction::MarkRead(arg(1).map(str::to_lowercase)),
                Some("clear-history") => NotifyAction::ClearHistory,
                Some("mode") => {
                    const USAGE: &str = "`notifications mode` takes an app and mute, temporary, normal or stationary";
                    let app = arg(1).context(USAGE)?.to_lowercase();
                    NotifyAction::SetMode(app, arg(2).and_then(crate::services::state::NotifyMode::parse).context(USAGE)?)
                }
                Some("dismiss") => NotifyAction::Dismiss(arg(1).and_then(|id| id.parse().ok())),
                Some("invoke") => NotifyAction::Invoke(
                    arg(1).and_then(|id| id.parse().ok()).context("`notifications invoke` takes an id")?,
                    arg(2).unwrap_or("default").to_string(),
                ),
                Some("take-over") => NotifyAction::TakeOver,
                Some("pick") => NotifyAction::Pick(match arg(1) {
                    None | Some("toggle") => NotifyPickCmd::Toggle,
                    Some("close") => NotifyPickCmd::Close,
                    Some("up") => NotifyPickCmd::Up,
                    Some("down") => NotifyPickCmd::Down,
                    Some("left") => NotifyPickCmd::Left,
                    Some("right") => NotifyPickCmd::Right,
                    Some("select") => NotifyPickCmd::Select,
                    Some("dismiss") => NotifyPickCmd::Dismiss,
                    Some(other) => {
                        bail!("`notifications pick` takes toggle, close, up, down, left, right, select or dismiss, not `{other}`")
                    }
                }),
                _ => bail!("`notifications` takes dnd, read, clear, clear-history, mode, dismiss, invoke, pick or take-over"),
            }),
            "move-window" => Action::MoveWindow,
            "resize-window" => Action::ResizeWindow,
            other => bail!("unknown action `{other}`"),
        };
        Ok(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_verbs() {
        let n = |s: &str| match Action::parse(s).unwrap() {
            Action::Notifications(a) => a,
            other => panic!("{other:?}"),
        };
        assert_eq!(n("notifications read"), NotifyAction::MarkRead(None));
        assert_eq!(n("notifications read Firefox"), NotifyAction::MarkRead(Some("firefox".into())));
        assert_eq!(n("notifications clear slack"), NotifyAction::Clear(Some("slack".into())));
        assert_eq!(n("notifications clear-history"), NotifyAction::ClearHistory);
        assert_eq!(n("notifications mode Slack mute"), NotifyAction::SetMode("slack".into(), crate::services::state::NotifyMode::Mute));
        assert!(Action::parse("notifications mode slack loud").is_err());
        assert!(matches!(
            Action::parse("menu open notifications rules:firefox").unwrap(),
            Action::Menu(crate::rinimenu::panel::MenuCmd::OpenAt(page, at)) if page == "notifications" && at == "rules:firefox"
        ));
        assert!(Action::parse("notifications bogus").is_err());
    }

    #[test]
    fn spawn_keeps_the_whole_command() {
        assert_eq!(
            Action::parse("spawn noctalia msg panel-toggle launcher").unwrap(),
            Action::Spawn("noctalia msg panel-toggle launcher".into())
        );
    }

    #[test]
    fn parses_workspace_actions() {
        assert_eq!(
            Action::parse("workspace 3").unwrap(),
            Action::Workspace(WorkspaceTarget::Index(3))
        );
        assert_eq!(
            Action::parse("move-to-workspace 2 silent").unwrap(),
            Action::MoveToWorkspace { target: WorkspaceTarget::Index(2), silent: true }
        );
        assert!(Action::parse("workspace 0").is_err());
        assert!(Action::parse("move-to-workspace 2 loud").is_err());
        assert_eq!(Action::parse("pin").unwrap(), Action::Pin);
        assert_eq!(Action::parse("close").unwrap(), Action::Close(None));
        assert_eq!(Action::parse("close 12").unwrap(), Action::Close(Some(12)));
        assert!(Action::parse("close firefox").is_err());
        assert!(Action::parse("pin now").is_err());
    }

    #[test]
    fn parses_stage_actions() {
        assert_eq!(Action::parse("stage cycle-next").unwrap(), Action::Stage(StageCmd::CycleNext));
        assert_eq!(Action::parse("stage togglelast").unwrap(), Action::Stage(StageCmd::ToggleLast));
        assert_eq!(Action::parse("stage select 4").unwrap(), Action::Stage(StageCmd::Select(4)));
        assert!(Action::parse("stage select 0").is_err());
        assert_eq!(Action::parse("board new").unwrap(), Action::Stage(StageCmd::New));
        assert_eq!(Action::parse("group dissolve").unwrap(), Action::Group(GroupCmd::Dissolve));
        assert_eq!(Action::parse("group toggle").unwrap(), Action::Group(GroupCmd::Toggle));
    }

    #[test]
    fn parses_set_and_tiling_actions() {
        assert_eq!(
            Action::parse("move-to-set new silent").unwrap(),
            Action::MoveToSet { target: SetTarget::New, silent: true }
        );
        assert_eq!(
            Action::parse("move-to-set 3").unwrap(),
            Action::MoveToSet { target: SetTarget::Index(3), silent: false }
        );
        assert_eq!(Action::parse("group add left").unwrap(), Action::Group(GroupCmd::Add(Direction::Left)));
        assert_eq!(Action::parse("group pop").unwrap(), Action::Group(GroupCmd::Pop(None)));
        assert_eq!(Action::parse("group pop up").unwrap(), Action::Group(GroupCmd::Pop(Some(Direction::Up))));
        assert_eq!(Action::parse("group right").unwrap(), Action::Group(GroupCmd::Side(Direction::Right)));
        assert!(Action::parse("group sideways").is_err());
        assert_eq!(Action::parse("expand left").unwrap(), Action::Expand(ExpandCmd::Dir(Direction::Left)));
        assert_eq!(Action::parse("expand commit").unwrap(), Action::Expand(ExpandCmd::Commit));
        assert_eq!(Action::parse("expand cancel").unwrap(), Action::Expand(ExpandCmd::Cancel));
        assert!(Action::parse("expand").is_err());
        assert_eq!(Action::parse("place up").unwrap(), Action::Place(PlaceCmd::Side(Direction::Up)));
        assert_eq!(Action::parse("place clear").unwrap(), Action::Place(PlaceCmd::Clear));
        assert_eq!(Action::parse("place show").unwrap(), Action::Place(PlaceCmd::Show));
        assert_eq!(Action::parse("focus-or-set down").unwrap(), Action::FocusOrSet(Direction::Down));
        assert_eq!(Action::parse("clipboard pick").unwrap(), Action::Clipboard(ClipAction::Pick(PickCmd::Toggle)));
        assert_eq!(Action::parse("rail cycle").unwrap(), Action::Rail(None));
        assert_eq!(Action::parse("board toggle-pin").unwrap(), Action::Stage(StageCmd::Pin(None)));
        assert_eq!(Action::parse("move-or-board down").unwrap(), Action::MoveOrBoard(Direction::Down));
        assert_eq!(Action::parse("screenshot").unwrap(), Action::Screenshot { target: ShotTarget::Screen, edit: false });
        assert_eq!(Action::parse("screenshot region edit").unwrap(), Action::Screenshot { target: ShotTarget::Region, edit: true });
        assert_eq!(Action::parse("screenshot thaw").unwrap(), Action::ScreenshotThaw);
        assert!(Action::parse("screenshot window").is_err());
        assert!(Action::parse("move-or-board left").is_err());
        assert_eq!(Action::parse("island compact").unwrap(), Action::Rail(Some(crate::config::RailMode::Compact)));
        assert!(Action::parse("rail sideways").is_err());
        // The board vocabulary, with the old names still understood.
        for (new, old) in [
            ("board select 3", "stage select 3"),
            ("board next", "stage cycle-next"),
            ("move-to-board 2 silent", "move-to-set 2 silent"),
            ("board-move up", "set-move up"),
            ("focus-or-board down", "focus-or-set down"),
            ("hub toggle wifi", "menu toggle wifi"),
            ("toggle-scratchboard", "toggle-special"),
            ("move-to-scratchboard", "move-to-special special"),
        ] {
            assert_eq!(Action::parse(new).unwrap(), Action::parse(old).unwrap(), "{new}");
        }
        assert_eq!(Action::parse("clipboard pick remove").unwrap(), Action::Clipboard(ClipAction::Pick(PickCmd::Remove)));
        assert!(Action::parse("clipboard pick sideways").is_err());
        assert!(Action::parse("focus-or-set left").is_err());
        assert!(Action::parse("place").is_err());
        assert!(Action::parse("place sideways").is_err());
        assert!(Action::parse("place left right").is_err());
        assert_eq!(Action::parse("resize right").unwrap(), Action::Resize { dir: Direction::Right, px: 40 });
        assert_eq!(Action::parse("resize up 80").unwrap(), Action::Resize { dir: Direction::Up, px: 80 });
        assert_eq!(Action::parse("set-move down").unwrap(), Action::SetMove(Direction::Down));
        assert_eq!(Action::parse("workspace-move next").unwrap(), Action::WorkspaceMove(true));
        assert_eq!(Action::parse("workspace-move prev").unwrap(), Action::WorkspaceMove(false));
        assert!(Action::parse("workspace-move 3").is_err());
        assert!(Action::parse("set-move left").is_err());
        assert!(Action::parse("layout spiral").is_err());
        assert!(Action::parse("move-to-set 0").is_err());
    }

    #[test]
    fn parses_power_actions() {
        use crate::power::KeepAwake;
        use crate::power::session::SessionAction;
        assert_eq!(Action::parse("keep-awake lid").unwrap(), Action::KeepAwake(Some(KeepAwake::Lid)));
        assert_eq!(Action::parse("keep-awake cycle").unwrap(), Action::KeepAwake(None));
        assert!(Action::parse("keep-awake forever").is_err());
        assert_eq!(Action::parse("session poweroff").unwrap(), Action::Session(SessionAction::PowerOff));
        assert!(Action::parse("session").is_err());
        assert_eq!(Action::parse("power-profile power-saver").unwrap(), Action::PowerProfile(Some("power-saver".into())));
    }

    #[test]
    fn parses_night_and_touch() {
        assert_eq!(Action::parse("night on").unwrap(), Action::Night(NightCmd::Set(Some(true))));
        assert_eq!(Action::parse("night toggle").unwrap(), Action::Night(NightCmd::Set(None)));
        // Alone it's the `rini msg night` query.
        assert!(Action::parse("night").is_err());
        assert_eq!(Action::parse("night auto").unwrap(), Action::Night(NightCmd::Auto));
        assert_eq!(Action::parse("night preview 3200K").unwrap(), Action::Night(NightCmd::Preview(Some(3200))));
        assert_eq!(Action::parse("night preview off").unwrap(), Action::Night(NightCmd::Preview(None)));
        assert!(Action::parse("night preview 12").is_err());
        assert!(Action::parse("night sometimes").is_err());
        assert_eq!(Action::parse("touch tap 10 20.5").unwrap(), Action::Touch(TouchCmd::Tap(10.0, 20.5)));
        assert_eq!(Action::parse("touch down 1 10 20").unwrap(), Action::Touch(TouchCmd::Down(1, 10.0, 20.0)));
        assert_eq!(Action::parse("touch move 1 15 25").unwrap(), Action::Touch(TouchCmd::Move(1, 15.0, 25.0)));
        assert_eq!(Action::parse("touch up 1").unwrap(), Action::Touch(TouchCmd::Up(1)));
        assert_eq!(
            Action::parse("key press Control_L").unwrap(),
            Action::Key(KeyCmd::Press, smithay::input::keyboard::Keysym::Control_L)
        );
        assert_eq!(Action::parse("key tap Tab").unwrap(), Action::Key(KeyCmd::Tap, smithay::input::keyboard::Keysym::Tab));
        assert!(Action::parse("key tap").is_err());
        assert!(Action::parse("key hold a").is_err());
        assert!(Action::parse("key tap NotAKey").is_err());
        assert_eq!(Action::parse("switcher").unwrap(), Action::Switcher(SwitcherCmd::Next));
        assert_eq!(Action::parse("switcher prev").unwrap(), Action::Switcher(SwitcherCmd::Prev));
        assert_eq!(Action::parse("switcher commit").unwrap(), Action::Switcher(SwitcherCmd::Commit));
        assert_eq!(Action::parse("switcher cancel").unwrap(), Action::Switcher(SwitcherCmd::Cancel));
        assert_eq!(Action::parse("overview").unwrap(), Action::Overview(OverviewCmd::Next));
        assert_eq!(Action::parse("overview down").unwrap(), Action::Overview(OverviewCmd::Down));
        assert_eq!(Action::parse("share right").unwrap(), Action::Share(ShareCmd::Right));
        assert_eq!(Action::parse("keys").unwrap(), Action::Keys(KeysCmd::Toggle));
        assert_eq!(Action::parse("keyboard-layout next").unwrap(), Action::KeyboardLayout(LayoutCmd::Next));
        assert_eq!(Action::parse("opacity down").unwrap(), Action::Opacity(OpacityCmd::Down));
        assert_eq!(Action::parse("quit").unwrap(), Action::Quit(QuitCmd::Ask));
        assert_eq!(Action::parse("exit now").unwrap(), Action::Quit(QuitCmd::Now));
        assert!(Action::parse("quit later").is_err());
        assert_eq!(Action::parse("opacity set 70%").unwrap(), Action::Opacity(OpacityCmd::Set(0.7)));
        assert!(Action::parse("opacity half").is_err());
        assert_eq!(Action::parse("keyboard-layout 2").unwrap(), Action::KeyboardLayout(LayoutCmd::Index(1)));
        assert!(Action::parse("keyboard-layout 0").is_err());
        assert_eq!(Action::parse("kbd-backlight set 1").unwrap(), Action::KbdBacklight(BacklightCmd::Set(1)));
        assert_eq!(Action::parse("kbd-backlight toggle").unwrap(), Action::KbdBacklight(BacklightCmd::Toggle));
        assert!(Action::parse("kbd-backlight bright").is_err());
        assert_eq!(Action::parse("notifications pick").unwrap(), Action::Notifications(NotifyAction::Pick(NotifyPickCmd::Toggle)));
        assert_eq!(Action::parse("notifications pick right").unwrap(), Action::Notifications(NotifyAction::Pick(NotifyPickCmd::Right)));
        assert!(Action::parse("notifications pick sideways").is_err());
        assert_eq!(Action::parse("keys close").unwrap(), Action::Keys(KeysCmd::Close));
        assert!(Action::parse("keys sideways").is_err());
        assert_eq!(Action::parse("share commit").unwrap(), Action::Share(ShareCmd::Commit));
        assert!(Action::parse("share").is_err(), "it only steers an open picker");
        assert!(Action::parse("share sideways").is_err());
        assert_eq!(Action::parse("overview commit").unwrap(), Action::Overview(OverviewCmd::Commit));
        assert!(Action::parse("overview sideways").is_err());
        assert!(Action::parse("touch down 1 10").is_err());
    }

    #[test]
    fn parses_menu_actions() {
        use crate::rinimenu::panel::MenuCmd;
        assert_eq!(Action::parse("menu").unwrap(), Action::Menu(MenuCmd::Toggle(None)));
        assert_eq!(Action::parse("menu open settings").unwrap(), Action::Menu(MenuCmd::Open(Some("settings".into()))));
        assert_eq!(Action::parse("menu wifi").unwrap(), Action::Menu(MenuCmd::Toggle(Some("wifi".into()))));
        assert_eq!(Action::parse("menu press button:home/lock").unwrap(), Action::Menu(MenuCmd::Press("button:home/lock".into())));
        assert!(Action::parse("menu press").is_err());
    }

    #[test]
    fn parses_media_actions() {
        assert_eq!(Action::parse("volume up").unwrap(), Action::Media(MediaAction::Volume(5)));
        assert_eq!(Action::parse("volume down 2").unwrap(), Action::Media(MediaAction::Volume(-2)));
        assert_eq!(Action::parse("volume mute").unwrap(), Action::Media(MediaAction::VolumeMute));
        assert_eq!(Action::parse("brightness up 10%").unwrap(), Action::Media(MediaAction::Brightness(10)));
        assert_eq!(Action::parse("mic-mute").unwrap(), Action::Media(MediaAction::MicMute));
        assert_eq!(Action::parse("volume set 40%").unwrap(), Action::Media(MediaAction::SetVolume(40)));
        assert!(Action::parse("brightness set 101").is_err());
        assert!(Action::parse("volume loud").is_err());
        assert!(Action::parse("brightness up 0").is_err());
    }

    #[test]
    fn specials_default_to_the_scratchpad() {
        assert_eq!(
            Action::parse("toggle-special").unwrap(),
            Action::ToggleSpecial(DEFAULT_SPECIAL.into())
        );
        assert_eq!(
            Action::parse("toggle-special qconsole").unwrap(),
            Action::ToggleSpecial("qconsole".into())
        );
    }

    #[test]
    fn rejects_unknown() {
        assert!(Action::parse("frobnicate").is_err());
        assert!(Action::parse("close now").is_err());
        assert!(Action::parse("spawn").is_err());
    }
}
