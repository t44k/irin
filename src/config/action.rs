//! The action grammar shared by binds, gestures and `lebedia msg`.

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
    /// 1-based position in the strip.
    Select(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Cut,
    Paste,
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

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Spawn(String),
    Close,
    Quit,
    Reload,
    Focus(Direction),
    FocusNext,
    FocusPrev,
    Move(Direction),
    Workspace(WorkspaceTarget),
    MoveToWorkspace { target: WorkspaceTarget, silent: bool },
    ToggleSpecial(String),
    MoveToSpecial(String),
    Stage(StageCmd),
    Fullscreen,
    Maximize,
    ToggleFloating,
    FocusOutput(OutputTarget),
    MoveToOutput(OutputTarget),
    SendShortcut(Shortcut),
    Dpms(Toggle),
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
                no_args()?;
                Action::Close
            }
            "quit" | "exit" => {
                no_args()?;
                Action::Quit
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
            "move" => Action::Move(Direction::parse(need(0)?)?),
            "workspace" => Action::Workspace(WorkspaceTarget::parse(need(0)?)?),
            "move-to-workspace" => {
                let target = WorkspaceTarget::parse(need(0)?)?;
                let silent = match arg(1) {
                    None => false,
                    Some("silent") => true,
                    Some(other) => bail!("unexpected `{other}`, did you mean `silent`?"),
                };
                Action::MoveToWorkspace { target, silent }
            }
            "toggle-special" => Action::ToggleSpecial(arg(0).unwrap_or(DEFAULT_SPECIAL).to_string()),
            "move-to-special" => Action::MoveToSpecial(arg(0).unwrap_or(DEFAULT_SPECIAL).to_string()),
            "stage" => Action::Stage(match need(0)? {
                "cycle-next" | "cyclenext" | "next" => StageCmd::CycleNext,
                "cycle-prev" | "cycleprev" | "prev" => StageCmd::CyclePrev,
                "toggle-last" | "togglelast" | "last" => StageCmd::ToggleLast,
                "select" => {
                    let n: usize = need(1)?.parse().context("`stage select` needs a number")?;
                    if n == 0 {
                        bail!("strip positions start at 1");
                    }
                    StageCmd::Select(n)
                }
                other => bail!("unknown stage command `{other}`"),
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
            "focus-output" => Action::FocusOutput(OutputTarget::parse(need(0)?)?),
            "move-to-output" => Action::MoveToOutput(OutputTarget::parse(need(0)?)?),
            "send-shortcut" => Action::SendShortcut(match need(0)? {
                "copy" => Shortcut::Copy,
                "cut" => Shortcut::Cut,
                "paste" => Shortcut::Paste,
                other => bail!("unknown shortcut `{other}` (copy, cut or paste)"),
            }),
            "dpms" => Action::Dpms(Toggle::parse(arg(0))?),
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
    }

    #[test]
    fn parses_stage_actions() {
        assert_eq!(Action::parse("stage cycle-next").unwrap(), Action::Stage(StageCmd::CycleNext));
        assert_eq!(Action::parse("stage togglelast").unwrap(), Action::Stage(StageCmd::ToggleLast));
        assert_eq!(Action::parse("stage select 4").unwrap(), Action::Stage(StageCmd::Select(4)));
        assert!(Action::parse("stage select 0").is_err());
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
