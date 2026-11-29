//! A toolbar button for screenshots: a region (left click) or every screen (right click), saved
//! under ~/Pictures/Screenshots and copied to the clipboard, with grim, slurp and wl-copy.

use crate::config::Action;
use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput};

const SCREENSHOT: &str = "\u{f0e51}";
const BTN_RIGHT: u32 = 0x111;

/// The shell command taking the shot.
fn command(region: bool) -> String {
    // A whole-screen shot waits for the toolbar to fold away first.
    let grab = if region { r#"grim -g "$(slurp -d)" "$f""# } else { r#"sleep 0.4; grim "$f""# };
    format!(
        r#"dir="$(xdg-user-dir PICTURES 2>/dev/null || echo "$HOME/Pictures")/Screenshots"; mkdir -p "$dir"; f="$dir/Screenshot_$(date +%Y-%m-%d_%H-%M-%S).png"; {grab} && wl-copy --type image/png < "$f" && notify-send -a Screenshot -i "$f" "Screenshot saved" "Copied, and saved as $f""#
    )
}

pub struct Screenshot {
    info: PluginInfo,
}

impl Screenshot {
    pub fn new() -> Screenshot {
        Screenshot {
            info: PluginInfo { id: "screenshot".into(), title: "Screenshot".into(), glyph: SCREENSHOT.into(), page: false, widgets: Vec::new() },
        }
    }
}

impl Plugin for Screenshot {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("screenshot", "Screenshot")]
    }

    fn tool(&self, _id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(SCREENSHOT, false))
    }

    fn tool_input(&mut self, _id: &str, input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let WidgetInput::Click { button } = input;
        out.push(Effect::Action(Action::Spawn(command(button != BTN_RIGHT))));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_saves_and_copies() {
        let region = super::command(true);
        assert!(region.contains("slurp") && region.contains("wl-copy") && region.contains("Screenshots"));
        assert!(!super::command(false).contains("slurp"));
    }
}
