//! The keys sheet (Mod+/): every bind, mouse bind and gesture the config has (the ones that
//! work: what didn't parse is left out), said in words and sorted into sections. Binds in a
//! series fold into one row: `Mod+1`…`Mod+9` → "Super 1–9  Go to workspace 1–9", `Mod+Left` and
//! `Mod+Right` → "Super ←→  Focus the tile that way"; binds that do the same share a row.

use std::collections::HashMap;

use smithay::input::keyboard::{Keysym, xkb};

use super::action::{BacklightCmd, LayoutCmd, OpacityCmd, 
    Action, ClipAction, ClipRef, DEFAULT_SPECIAL, Direction, ExpandCmd, GroupCmd, KeysCmd, MediaAction, NightCmd, NotifyAction,
    OutputTarget, OverviewCmd, PickCmd, PlaceCmd, SetTarget, Shortcut, ShotTarget, StageCmd, SwitcherCmd, Toggle,
    WorkspaceTarget,
};
use super::Config;
use super::keys::{BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE, Mods};

/// The sheet's sections, in the order they show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Select,
    Move,
    Arrange,
    Windows,
    Apps,
    Clipboard,
    Screenshots,
    Media,
    Session,
    Pointer,
}

impl Category {
    pub fn title(self) -> &'static str {
        match self {
            Category::Select => "Select",
            Category::Move => "Move",
            Category::Arrange => "Resize & arrange",
            Category::Windows => "Windows",
            Category::Apps => "Apps & menus",
            Category::Clipboard => "Clipboard",
            Category::Screenshots => "Screenshots",
            Category::Media => "Media",
            Category::Session => "Session",
            Category::Pointer => "Mouse & touch",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

/// One line: the keys that do it (each a list of key caps; more than one when several binds do
/// the same) and what it does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Row {
    pub keys: Vec<Vec<String>>,
    pub what: String,
}

/// What an action does, in words.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    pub category: Category,
    /// Its place in the section.
    pub order: u16,
    pub text: String,
    /// Binds of one series (the same `family`, modifiers and wording) fold into one row.
    pub series: Option<Series>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub family: &'static str,
    /// The folded row's words; `{n}` becomes the numbers ("1–9").
    pub text: &'static str,
    pub step: Step,
}

/// What changes along a series, and must match its key (the digit, the arrow).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Number(u32),
    Dir(Direction),
}

fn side(dir: Direction) -> &'static str {
    match dir {
        Direction::Left => "on the left",
        Direction::Right => "on the right",
        Direction::Up => "above",
        Direction::Down => "below",
    }
}

fn way(dir: Direction) -> &'static str {
    match dir {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

fn arrow(dir: Direction) -> &'static str {
    match dir {
        Direction::Left => "←",
        Direction::Right => "→",
        Direction::Up => "↑",
        Direction::Down => "↓",
    }
}

/// `spawn`'s command as it reads: the program without its path.
fn command_words(cmd: &str) -> String {
    let mut words = cmd.split_whitespace();
    let program = words.next().unwrap_or_default();
    let program = program.rsplit('/').next().unwrap_or(program);
    std::iter::once(program).chain(words).collect::<Vec<_>>().join(" ")
}

/// What `action` does, for the sheet; None for what's no use there (testing, the overlays'
/// own steps). `specials` names the special workspaces: name → what to call it.
pub fn describe(action: &Action, specials: &HashMap<String, String>) -> Option<Described> {
    use Category::*;
    let one = |category, order, text: String| Some(Described { category, order, text, series: None });
    let series = |category, order, text: String, family, series_text, step| {
        Some(Described { category, order, text, series: Some(Series { family, text: series_text, step }) })
    };
    let special = |name: &str| specials.get(name).cloned().unwrap_or_else(|| name.to_string());
    match action {
        // Select.
        Action::Focus(d) => series(Select, 10, format!("Focus the tile {}", side(*d)), "focus", "Focus the tile that way", Step::Dir(*d)),
        Action::FocusOrSet(d) => series(
            Select,
            11,
            format!("Focus the tile {} (the board {} at the edge)", side(*d), side(*d)),
            "focus-or-board",
            "Focus the tile that way, the next board at the edge",
            Step::Dir(*d),
        ),
        Action::FocusNext => one(Select, 12, "Focus the next window".into()),
        Action::FocusPrev => one(Select, 12, "Focus the previous window".into()),
        Action::Switcher(SwitcherCmd::Next) => one(Select, 20, "Switch windows, the last used first".into()),
        Action::Switcher(SwitcherCmd::Prev) => one(Select, 21, "Switch windows, the oldest first".into()),
        Action::Overview(OverviewCmd::Next) => one(Select, 22, "Every workspace's boards".into()),
        Action::Overview(OverviewCmd::Prev) => one(Select, 23, "Every workspace's boards, going back".into()),
        Action::Group(GroupCmd::Next) => one(Select, 25, "Next tab in the group".into()),
        Action::Group(GroupCmd::Prev) => one(Select, 25, "Previous tab in the group".into()),
        Action::Stage(StageCmd::Select(n)) => {
            series(Select, 30, format!("Show board {n}"), "board-select", "Show board {n}", Step::Number(*n as u32))
        }
        Action::Stage(StageCmd::CycleNext) => one(Select, 31, "Show the next board".into()),
        Action::Stage(StageCmd::CyclePrev) => one(Select, 31, "Show the previous board".into()),
        Action::Stage(StageCmd::ToggleLast) => one(Select, 32, "Back to the last board".into()),
        Action::Stage(StageCmd::New) => one(Select, 33, "A new board after this one".into()),
        Action::Workspace(WorkspaceTarget::Index(n)) => {
            series(Select, 40, format!("Go to workspace {n}"), "workspace", "Go to workspace {n}", Step::Number(*n))
        }
        Action::Workspace(WorkspaceTarget::Next) => one(Select, 41, "Next workspace".into()),
        Action::Workspace(WorkspaceTarget::Prev) => one(Select, 41, "Previous workspace".into()),
        Action::Workspace(WorkspaceTarget::Back) => one(Select, 42, "Back to the last workspace".into()),
        Action::ToggleSpecial(name) => one(Select, 50, format!("Show or hide {}", special(name))),
        Action::FocusOutput(OutputTarget::Dir(d)) => {
            series(Select, 60, format!("Focus the monitor {}", side(*d)), "focus-output", "Focus the monitor that way", Step::Dir(*d))
        }
        Action::FocusOutput(OutputTarget::Next) => one(Select, 60, "Focus the next monitor".into()),
        Action::FocusOutput(OutputTarget::Name(name)) => one(Select, 60, format!("Focus {name}")),

        // Move.
        Action::Move(d) => series(Move, 10, format!("Swap with the tile {}", side(*d)), "move", "Swap with the tile that way", Step::Dir(*d)),
        Action::MoveOrBoard(d) => series(
            Move,
            11,
            format!("Swap with the tile {} (to the board {} at the edge)", side(*d), side(*d)),
            "move-or-board",
            "Swap with the tile that way, to the next board at the edge",
            Step::Dir(*d),
        ),
        Action::Group(GroupCmd::Side(d)) => series(
            Move,
            15,
            format!("Join the group {}, or leave it that way", side(*d)),
            "group-side",
            "Join the group that way, or leave it that way",
            Step::Dir(*d),
        ),
        Action::Group(GroupCmd::Add(d)) => {
            series(Move, 16, format!("Into the group {}", side(*d)), "group-add", "Into the group that way", Step::Dir(*d))
        }
        Action::MoveToSet { target, silent } => {
            let stay = if *silent { " (you stay)" } else { "" };
            match target {
                SetTarget::Index(n) if *silent => series(
                    Move,
                    20,
                    format!("Window to board {n}{stay}"),
                    "move-to-board-silent",
                    "Window to board {n} (you stay)",
                    Step::Number(*n as u32),
                ),
                SetTarget::Index(n) => series(Move, 20, format!("Window to board {n}"), "move-to-board", "Window to board {n}", Step::Number(*n as u32)),
                SetTarget::Next => one(Move, 21, format!("Window to the next board{stay}")),
                SetTarget::Prev => one(Move, 21, format!("Window to the previous board{stay}")),
                SetTarget::New => one(Move, 22, format!("Window to a new board{stay}")),
            }
        }
        Action::SetMove(d) => series(
            Move,
            if *d == Direction::Down { 26 } else { 25 },
            format!("Move the board {} the rail", way(*d)),
            "board-move",
            "Move the board along the rail",
            Step::Dir(*d),
        ),
        Action::WorkspaceMove(next) => one(Move, if *next { 28 } else { 27 }, format!("Move the workspace one place {}", if *next { "on" } else { "back" })),
        Action::MoveToWorkspace { target, silent } => {
            let (verb, follow) = if *silent { ("Send the window", "") } else { ("Window", " and follow") };
            match target {
                WorkspaceTarget::Index(n) if *silent => series(
                    Move,
                    30,
                    format!("{verb} to workspace {n}"),
                    "move-to-workspace-silent",
                    "Send the window to workspace {n}",
                    Step::Number(*n),
                ),
                WorkspaceTarget::Index(n) => series(
                    Move,
                    31,
                    format!("{verb} to workspace {n}{follow}"),
                    "move-to-workspace",
                    "Window to workspace {n} and follow",
                    Step::Number(*n),
                ),
                WorkspaceTarget::Next => one(Move, 32, format!("{verb} to the next workspace{follow}")),
                WorkspaceTarget::Prev => one(Move, 32, format!("{verb} to the previous workspace{follow}")),
                WorkspaceTarget::Back => one(Move, 32, format!("{verb} to the last workspace{follow}")),
            }
        }
        Action::MoveToSpecial(name) => one(Move, 40, format!("Send the window to {}", special(name))),
        Action::MoveToOutput(OutputTarget::Dir(d)) => series(
            Move,
            50,
            format!("Window to the monitor {}", side(*d)),
            "move-to-output",
            "Window to the monitor that way",
            Step::Dir(*d),
        ),
        Action::MoveToOutput(OutputTarget::Next) => one(Move, 50, "Window to the next monitor".into()),
        Action::MoveToOutput(OutputTarget::Name(name)) => one(Move, 50, format!("Window to {name}")),

        // Resize and arrange.
        Action::Resize { dir, .. } => series(Arrange, 10, format!("Resize the tile {}", way(*dir)), "resize", "Resize the tile", Step::Dir(*dir)),
        Action::Expand(ExpandCmd::Dir(d)) => series(
            Arrange,
            20,
            format!("Grow the tile {} over its neighbours", way(*d)),
            "expand",
            "Grow the tile over its neighbours (let go to apply)",
            Step::Dir(*d),
        ),
        Action::Place(PlaceCmd::Side(d)) => series(
            Arrange,
            30,
            format!("The next window opens {}", side(*d)),
            "place",
            "Where the next window opens",
            Step::Dir(*d),
        ),
        Action::Place(PlaceCmd::Clear) => one(Arrange, 31, "The next window opens where it would".into()),
        Action::Place(PlaceCmd::Show) => one(Arrange, 32, "Show where the next window opens".into()),
        Action::ToggleSplit => one(Arrange, 40, "Turn the split around".into()),
        Action::Layout(name) => one(Arrange, 41, format!("The {name} layout")),
        Action::Group(GroupCmd::Toggle) => one(Arrange, 50, "Group the window, or take it out of its group".into()),
        Action::Group(GroupCmd::Dissolve) => one(Arrange, 52, "Break the group up".into()),
        Action::Group(GroupCmd::Pop(_)) => one(Arrange, 51, "Take the window out of its group".into()),
        Action::Stage(StageCmd::Pin(None)) => one(Arrange, 60, "Pin the board to every workspace, or unpin it".into()),
        Action::Stage(StageCmd::Pin(Some(pin))) => {
            one(Arrange, 60, if *pin { "Pin the board to every workspace" } else { "Unpin the board" }.into())
        }

        // Windows.
        Action::Close(None) => one(Windows, 10, "Close the window".into()),
        Action::Fullscreen => one(Windows, 20, "Fullscreen".into()),
        Action::Maximize => one(Windows, 21, "Maximize".into()),
        Action::ToggleFloating => one(Windows, 22, "Float the window, or tile it".into()),
        Action::Pin => one(Windows, 23, "Show the window on every board".into()),

        // Apps and menus.
        Action::Spawn(cmd) => one(Apps, 10, format!("Run {}", command_words(cmd))),
        Action::Launcher(crate::ui::launcher::LauncherCmd::Toggle | crate::ui::launcher::LauncherCmd::Open) => {
            one(Apps, 20, "App launcher".into())
        }
        Action::Menu(crate::irinmenu::panel::MenuCmd::Toggle(page) | crate::irinmenu::panel::MenuCmd::Open(page)) => {
            let text = match page.as_deref() {
                None => "The hub".to_string(),
                Some("notifications") => "Notifications".to_string(),
                Some(page) => {
                    let mut chars = page.chars();
                    let page: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
                    format!("The hub: {}", page.replace('-', " "))
                }
            };
            one(Apps, 21, text)
        }
        Action::Rail(None) => one(Apps, 30, "Menu island and rail: full, compact, hidden".into()),
        Action::Rail(Some(mode)) => one(Apps, 30, format!("Menu island and rail: {}", mode.name())),
        Action::Keys(KeysCmd::Toggle | KeysCmd::Open) => one(Apps, 40, "These keys".into()),
        Action::Weather(None) => one(Apps, 50, "Refresh the weather".into()),
        Action::Weather(Some(place)) => one(Apps, 50, format!("The weather in {place}")),
        Action::Plugin(id, args) => one(Apps, 60, format!("{id}: {}", args.join(" "))),
        Action::Notifications(NotifyAction::Pick(crate::config::action::NotifyPickCmd::Toggle)) => {
            one(Apps, 22, "Waiting notifications".into())
        }
        Action::Notifications(NotifyAction::Clear(_)) => one(Apps, 70, "Clear the notifications".into()),
        Action::Notifications(NotifyAction::MarkRead(_)) => one(Apps, 70, "Mark the notifications read".into()),
        Action::Notifications(NotifyAction::Dismiss(None)) => one(Apps, 71, "Dismiss the newest notification".into()),
        Action::Notifications(NotifyAction::ClearHistory) => one(Apps, 72, "Delete the notification history".into()),

        // Clipboard.
        Action::SendShortcut(Shortcut::Copy) => one(Clipboard, 10, "Copy".into()),
        Action::SendShortcut(Shortcut::Cut) => one(Clipboard, 11, "Cut".into()),
        Action::SendShortcut(Shortcut::Paste) => one(Clipboard, 12, "Paste".into()),
        Action::Clipboard(ClipAction::Pick(PickCmd::Toggle)) => one(Clipboard, 20, "Clipboard history".into()),
        Action::Clipboard(ClipAction::Copy(ClipRef::Nth(n))) => one(Clipboard, 21, format!("Copy the copy {n} back again")),
        Action::Clipboard(ClipAction::Paste(ClipRef::Nth(n))) => one(Clipboard, 22, format!("Paste the copy {n} back")),
        Action::Clipboard(ClipAction::Clear) => one(Clipboard, 23, "Clear the clipboard history".into()),

        // Screenshots.
        Action::Screenshot { target, edit } => {
            let what = match target {
                ShotTarget::Screen => "The screen",
                ShotTarget::Region => "A region",
                ShotTarget::All => "Every screen",
            };
            let order = match target {
                ShotTarget::Screen => 10,
                ShotTarget::Region => 11,
                ShotTarget::All => 12,
            };
            one(Screenshots, order + if *edit { 5 } else { 0 }, format!("{what}{}", if *edit { ", to edit" } else { ", saved and copied" }))
        }

        // Media.
        Action::Media(MediaAction::Volume(step)) => one(Media, 10, if *step > 0 { "Volume up" } else { "Volume down" }.into()),
        Action::Media(MediaAction::VolumeMute) => one(Media, 11, "Mute".into()),
        Action::Media(MediaAction::MicMute) => one(Media, 12, "Mute the microphone".into()),
        Action::Media(MediaAction::SetVolume(n)) => one(Media, 13, format!("Volume to {n}%")),
        Action::Media(MediaAction::Brightness(step)) => one(Media, 20, if *step > 0 { "Brighter" } else { "Darker" }.into()),
        Action::Media(MediaAction::SetBrightness(n)) => one(Media, 21, format!("Brightness to {n}%")),
        Action::Player(cmd) => {
            use crate::services::PlayerCmd as P;
            let text = match cmd {
                P::PlayPause => "Play or pause",
                P::Play => "Play",
                P::Pause => "Pause",
                P::Next => "Next track",
                P::Previous => "Previous track",
                P::Stop => "Stop",
                P::SetPosition(_) => return None,
            };
            one(Media, 30, text.into())
        }

        // Session.
        Action::Lock => one(Session, 10, "Lock the screen".into()),
        Action::Session(action) => {
            use crate::power::session::SessionAction as S;
            let text = match action {
                S::Lock => "Lock the screen",
                S::Logout => "Log out",
                S::Suspend => "Suspend",
                S::Reboot => "Restart",
                S::PowerOff => "Power off",
            };
            one(Session, 11, text.into())
        }
        Action::Quit(_) => one(Session, 20, "Quit irin".into()),
        Action::Reload => one(Session, 21, "Reload the config".into()),
        Action::Dpms(toggle) => one(
            Session,
            30,
            match toggle {
                Toggle::On => "Screens on",
                Toggle::Off => "Screens off",
                Toggle::Toggle => "Screens off or on",
            }
            .into(),
        ),
        Action::KeepAwake(None) => one(Session, 31, "Keep awake: the next level".into()),
        Action::KeepAwake(Some(level)) => one(Session, 31, format!("Keep awake: {}", level.label().to_lowercase())),
        Action::Notifications(NotifyAction::Dnd(on)) => one(
            Session,
            32,
            match on {
                None => "Do not disturb, on or off",
                Some(true) => "Do not disturb",
                Some(false) => "Disturb again",
            }
            .into(),
        ),
        Action::Night(NightCmd::Set(on)) => one(
            Session,
            33,
            match on {
                None => "Night light, on or off",
                Some(true) => "Night light on",
                Some(false) => "Night light off",
            }
            .into(),
        ),
        Action::Night(NightCmd::Auto) => one(Session, 33, "Night light on its schedule".into()),
        Action::PowerProfile(None) => one(Session, 34, "The next power profile".into()),
        Action::PowerProfile(Some(name)) => one(Session, 34, format!("Power profile: {name}")),
        Action::WindowSettings => one(Windows, 61, "The window's settings (its rule)".into()),
        Action::Opacity(cmd) => one(
            Windows,
            60,
            match cmd {
                OpacityCmd::Down => "A floating window more see-through".into(),
                OpacityCmd::Up => "A floating window less see-through".into(),
                OpacityCmd::Set(o) => format!("A floating window at {:.0}% opacity", o * 100.0),
                OpacityCmd::Reset => "A floating window opaque again".into(),
            },
        ),
        Action::KeyboardLayout(cmd) => one(
            Session,
            40,
            match cmd {
                LayoutCmd::Next => "The next keyboard layout".into(),
                LayoutCmd::Prev => "The previous keyboard layout".into(),
                LayoutCmd::Index(n) => format!("Keyboard layout {}", n + 1),
            },
        ),
        Action::KbdBacklight(cmd) => one(
            Session,
            41,
            match cmd {
                BacklightCmd::Up => "Keyboard backlight brighter".into(),
                BacklightCmd::Down => "Keyboard backlight dimmer".into(),
                BacklightCmd::Toggle => "Keyboard backlight on or off".into(),
                BacklightCmd::Set(n) => format!("Keyboard backlight at level {n}"),
            },
        ),

        // Mouse binds.
        Action::MoveWindow => one(Pointer, 10, "Drag a window".into()),
        Action::ResizeWindow => one(Pointer, 11, "Resize a window".into()),

        _ => None,
    }
}

/// The keys of the first bind that does `action` ("Super+Shift+Space"), if one does.
pub fn bind_keys(config: &Config, action: &Action) -> Option<String> {
    let bind = config.compiled.binds.iter().find(|b| &b.action == action)?;
    let mut caps = mod_caps(bind.combo.mods);
    caps.push(key_label(bind.combo.key));
    Some(caps.join("+"))
}

/// A key as its cap shows it.
pub fn key_label(sym: Keysym) -> String {
    let name = xkb::keysym_get_name(sym);
    let fixed = match name.as_str() {
        "Return" | "KP_Enter" => "Enter",
        "space" => "Space",
        "Tab" | "ISO_Left_Tab" => "Tab",
        "BackSpace" => "Backspace",
        "Escape" => "Esc",
        "Delete" => "Del",
        "Left" | "KP_Left" => "←",
        "Right" | "KP_Right" => "→",
        "Up" | "KP_Up" => "↑",
        "Down" | "KP_Down" => "↓",
        "Page_Up" | "Prior" => "PgUp",
        "Page_Down" | "Next" => "PgDn",
        "grave" => "`",
        "asciitilde" => "~",
        "minus" => "-",
        "equal" => "=",
        "plus" => "+",
        "bracketleft" => "[",
        "bracketright" => "]",
        "slash" => "/",
        "backslash" => "\\",
        "comma" => ",",
        "period" => ".",
        "semicolon" => ";",
        "apostrophe" => "'",
        "XF86AudioRaiseVolume" => "Vol +",
        "XF86AudioLowerVolume" => "Vol −",
        "XF86AudioMute" => "Mute",
        "XF86AudioMicMute" => "Mic mute",
        "XF86MonBrightnessUp" => "Bright +",
        "XF86MonBrightnessDown" => "Bright −",
        "XF86AudioPlay" => "Play",
        "XF86AudioPause" => "Pause",
        "XF86AudioNext" => "Next",
        "XF86AudioPrev" => "Prev",
        "XF86AudioStop" => "Stop",
        "XF86SelectiveScreenshot" => "Snip",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    if let Some(rest) = name.strip_prefix("XF86") {
        return rest.into();
    }
    match sym.key_char() {
        Some(c) if !c.is_whitespace() && !c.is_control() => c.to_uppercase().collect(),
        _ => name.replace('_', " "),
    }
}

fn button_label(button: u32) -> String {
    match button {
        BTN_LEFT => "Left button".into(),
        BTN_RIGHT => "Right button".into(),
        BTN_MIDDLE => "Middle button".into(),
        BTN_SIDE => "Back button".into(),
        BTN_EXTRA => "Forward button".into(),
        other => format!("Button {other:#x}"),
    }
}

fn mod_caps(mods: Mods) -> Vec<String> {
    [(mods.logo, "Super"), (mods.ctrl, "Ctrl"), (mods.alt, "Alt"), (mods.shift, "Shift")]
        .into_iter()
        .filter(|(held, _)| *held)
        .map(|(_, name)| name.to_string())
        .collect()
}

/// "1–9", "1–3, 5".
fn number_range(mut numbers: Vec<u32>) -> String {
    numbers.sort_unstable();
    numbers.dedup();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for n in numbers {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == n => *end = n,
            _ => runs.push((n, n)),
        }
    }
    runs.iter()
        .map(|&(a, b)| match b - a {
            0 => a.to_string(),
            1 => format!("{a}, {b}"),
            _ => format!("{a}–{b}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A bind, mouse bind or gesture on its way to a row.
struct Entry {
    described: Described,
    mods: Mods,
    /// The last cap: the key, button or swipe.
    cap: String,
    /// Which step of a series the key is, if it is one (the digit, the arrow).
    key_step: Option<Step>,
}

fn key_step(sym: Keysym) -> Option<Step> {
    let name = xkb::keysym_get_name(sym);
    let dir = match name.as_str() {
        "Left" | "KP_Left" => Some(Direction::Left),
        "Right" | "KP_Right" => Some(Direction::Right),
        "Up" | "KP_Up" => Some(Direction::Up),
        "Down" | "KP_Down" => Some(Direction::Down),
        _ => None,
    };
    dir.map(Step::Dir).or_else(|| sym.key_char().and_then(|c| c.to_digit(10)).map(Step::Number))
}

/// The sheet for `config`'s binds, mouse binds and gestures.
pub fn key_sheet(config: &Config) -> Vec<Section> {
    // The special workspaces by what they're called: the scratchboard, else their name and the
    // label the workspace indicator shows ("qconsole (~)").
    let mut specials: HashMap<String, String> = HashMap::from([(DEFAULT_SPECIAL.to_string(), "the scratchboard".to_string())]);
    for s in &config.special {
        let name = if s.name == DEFAULT_SPECIAL { "the scratchboard".to_string() } else { s.name.clone() };
        let label = s.label.as_ref().filter(|l| !l.is_empty() && **l != s.name).map(|l| format!(" ({l})")).unwrap_or_default();
        specials.insert(s.name.clone(), format!("{name}{label}"));
    }
    let compiled = &config.compiled;
    let mut entries = Vec::new();
    for bind in &compiled.binds {
        let described = match (&bind.desc, describe(&bind.action, &specials)) {
            // Its own words: never folded into a series.
            (Some(desc), d) => Described {
                category: d.as_ref().map_or(Category::Apps, |d| d.category),
                order: d.as_ref().map_or(10, |d| d.order),
                text: desc.clone(),
                series: None,
            },
            (None, Some(d)) => d,
            (None, None) => continue,
        };
        entries.push(Entry { described, mods: bind.combo.mods, cap: key_label(bind.combo.key), key_step: key_step(bind.combo.key) });
    }
    for bind in &compiled.mouse_binds {
        if let Some(mut described) = describe(&bind.action, &specials) {
            described.category = Category::Pointer;
            entries.push(Entry { described, mods: bind.combo.mods, cap: button_label(bind.combo.button), key_step: None });
        }
    }
    for gesture in &compiled.gestures {
        if let Some(mut described) = describe(&gesture.action, &specials) {
            described.category = Category::Pointer;
            described.order = 100 + described.order.min(99);
            described.series = None;
            let cap = format!("{} fingers {}", gesture.fingers, arrow(gesture.direction));
            entries.push(Entry { described, mods: Mods::default(), cap, key_step: None });
        }
    }

    // Series: the binds of one family, with the same modifiers, each on its own step's key.
    struct Built {
        category: Category,
        order: u16,
        mods_count: usize,
        row: Row,
    }
    let mut built: Vec<Built> = Vec::new();
    let mut used = vec![false; entries.len()];
    for i in 0..entries.len() {
        let Some(series) = entries[i].described.series.clone() else { continue };
        if used[i] || entries[i].key_step != Some(series.step) {
            continue;
        }
        let members: Vec<usize> = (i..entries.len())
            .filter(|&j| {
                let e = &entries[j];
                !used[j]
                    && e.mods == entries[i].mods
                    && e.described.category == entries[i].described.category
                    && e.described.series.as_ref().is_some_and(|s| s.family == series.family && Some(s.step) == e.key_step)
            })
            .collect();
        if members.len() < 2 {
            continue;
        }
        let steps: Vec<Step> = members.iter().filter_map(|&j| entries[j].key_step).collect();
        let (cap, text) = match series.step {
            Step::Number(_) => {
                let range = number_range(steps.iter().filter_map(|s| if let Step::Number(n) = s { Some(*n) } else { None }).collect());
                (range.clone(), series.text.replace("{n}", &range))
            }
            Step::Dir(_) => {
                let has = |d: Direction| steps.contains(&Step::Dir(d));
                let cap: String = [Direction::Left, Direction::Right, Direction::Up, Direction::Down]
                    .into_iter()
                    .filter(|d| has(*d))
                    .map(arrow)
                    .collect();
                (cap, series.text.to_string())
            }
        };
        let mut caps = mod_caps(entries[i].mods);
        caps.push(cap);
        let order = members.iter().map(|&j| entries[j].described.order).min().unwrap_or(0);
        for &j in &members {
            used[j] = true;
        }
        built.push(Built {
            category: entries[i].described.category,
            order,
            mods_count: caps.len(),
            row: Row { keys: vec![caps], what: text },
        });
    }
    for (entry, used) in entries.iter().zip(&used) {
        if *used {
            continue;
        }
        let mut caps = mod_caps(entry.mods);
        caps.push(entry.cap.clone());
        built.push(Built {
            category: entry.described.category,
            order: entry.described.order,
            mods_count: caps.len(),
            row: Row { keys: vec![caps], what: entry.described.text.clone() },
        });
    }

    // Binds doing the same thing share a row; then each section in its order.
    built.sort_by(|a, b| (a.category, a.order, a.mods_count, &a.row.keys).cmp(&(b.category, b.order, b.mods_count, &b.row.keys)));
    let mut sections: Vec<Section> = Vec::new();
    let mut current: Option<Category> = None;
    for item in built {
        if current != Some(item.category) {
            current = Some(item.category);
            sections.push(Section { title: item.category.title(), rows: Vec::new() });
        }
        let rows = &mut sections.last_mut().expect("pushed above").rows;
        match rows.iter_mut().find(|r| r.what == item.row.what) {
            Some(row) => row.keys.extend(item.row.keys),
            None => rows.push(item.row),
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(binds: &str) -> Vec<Section> {
        let config = Config::parse(&format!("[binds]\n{binds}\n[[gesture]]\nfingers = 3\ndirection = \"up\"\naction = \"close\"\n"), None).unwrap();
        key_sheet(&config)
    }

    fn find<'a>(sections: &'a [Section], what: &str) -> Option<&'a Row> {
        sections.iter().flat_map(|s| &s.rows).find(|r| r.what == what)
    }

    #[test]
    fn number_series_fold_into_one_row() {
        let binds: String = (1..=9).map(|n| format!("\"Mod+{n}\" = \"workspace {n}\"\n\"Mod+Shift+{n}\" = \"move-to-workspace {n} silent\"\n")).collect();
        let s = sheet(&binds);
        let row = find(&s, "Go to workspace 1–9").expect("folded");
        assert_eq!(row.keys, vec![vec!["Super".to_string(), "1–9".to_string()]]);
        assert!(find(&s, "Send the window to workspace 1–9").is_some());
        assert_eq!(s[0].title, "Select");
        assert_eq!(s.iter().find(|x| x.title == "Move").map(|x| x.rows.len()), Some(1));
    }

    #[test]
    fn arrows_fold_and_lone_ones_say_which_way() {
        let s = sheet("\"Mod+Left\" = \"focus left\"\n\"Mod+Right\" = \"focus right\"\n\"Mod+H\" = \"move left\"\n");
        let row = find(&s, "Focus the tile that way").expect("folded");
        assert_eq!(row.keys, vec![vec!["Super".to_string(), "←→".to_string()]]);
        // Not on an arrow: no series, its own words.
        let lone = find(&s, "Swap with the tile on the left").expect("single");
        assert_eq!(lone.keys, vec![vec!["Super".to_string(), "H".to_string()]]);
    }

    #[test]
    fn the_same_action_shares_a_row() {
        let s = sheet("\"Mod+Space\" = \"launcher\"\n\"Mod+Alt+Space\" = \"launcher\"\n");
        let row = find(&s, "App launcher").unwrap();
        assert_eq!(row.keys.len(), 2);
        assert_eq!(row.keys[0], vec!["Super".to_string(), "Space".to_string()]);
    }

    #[test]
    fn own_words_and_gestures_and_unlisted_ones() {
        let s = sheet(
            "\"Mod+E\" = { action = \"spawn ~/.local/bin/tui-toggle jamail\", desc = \"Mail\" }\n\"Mod+R\" = \"spawn ~/bin/foo --bar\"\n\"Mod+F12\" = \"key tap a\"\n",
        );
        assert!(find(&s, "Mail").is_some());
        assert!(find(&s, "Run foo --bar").is_some(), "{s:?}");
        assert!(s.iter().flat_map(|x| &x.rows).all(|r| !r.what.contains("key")), "testing actions stay out");
        let swipe = find(&s, "Close the window").expect("the gesture");
        assert_eq!(swipe.keys, vec![vec!["3 fingers ↑".to_string()]]);
        assert_eq!(s.last().unwrap().title, "Mouse & touch");
    }

    #[test]
    fn ranges_read_well() {
        assert_eq!(number_range(vec![3, 1, 2]), "1–3");
        assert_eq!(number_range(vec![1, 2, 5]), "1, 2, 5");
        assert_eq!(number_range(vec![1, 2, 3, 5, 7, 8, 9]), "1–3, 5, 7–9");
    }

    #[test]
    fn keys_read_well() {
        let k = |name: &str| key_label(crate::config::keys::keysym_from_name(name).unwrap());
        assert_eq!(k("Return"), "Enter");
        assert_eq!(k("grave"), "`");
        assert_eq!(k("q"), "Q");
        assert_eq!(k("F5"), "F5");
        assert_eq!(k("XF86AudioRaiseVolume"), "Vol +");
        assert_eq!(k("Page_Up"), "PgUp");
    }
}
