//! `screenshot [screen|region|all] [edit]`: grim (with slurp for a region) saving into the
//! screenshots folder and copying the picture, or with `edit` handing it to the editor.

use crate::config::ScreenshotConfig;
use crate::config::action::ShotTarget;
use crate::state::Lebedia;

/// The shell command for a shot of `target`; `output` names the focused screen, and `wait`
/// lets the island's fold-out fold away first.
pub fn command(target: ShotTarget, edit: bool, output: Option<&str>, config: &ScreenshotConfig, wait: bool) -> String {
    let (pick, geometry) = match target {
        ShotTarget::Screen => ("", output.map(|o| format!("-o {} ", quote(o))).unwrap_or_default()),
        // A cancelled pick takes nothing.
        ShotTarget::Region => (r#"g="$(slurp -d)" || exit; "#, r#"-g "$g" "#.to_string()),
        ShotTarget::All => ("", String::new()),
    };
    let pause = if wait && target != ShotTarget::Region { "sleep 0.3; " } else { "" };
    let editor = config.editor.as_deref().map(str::trim).filter(|e| !e.is_empty());
    if edit && let Some(editor) = editor {
        return format!("{pick}{pause}grim {geometry}- | {editor}");
    }
    let dir = match config.dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(dir) => quote(&expand_home(dir)),
        None => r#""$(xdg-user-dir PICTURES 2>/dev/null || echo "$HOME/Pictures")/Screenshots""#.into(),
    };
    format!(
        r#"{pick}{pause}dir={dir}; mkdir -p "$dir"; f="$dir/Screenshot_$(date +%Y-%m-%d_%H-%M-%S).png"; grim {geometry}"$f" && wl-copy --type image/png < "$f" && notify-send -a Screenshot -i "$f" "Screenshot saved" "Copied, and saved as $f""#
    )
}

fn expand_home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => path.to_string(),
    }
}

/// `text` in single quotes for sh.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl Lebedia {
    pub fn screenshot(&mut self, target: ShotTarget, edit: bool) {
        let output = self.active_output().map(|o| o.name());
        let cmd = command(target, edit, output.as_deref(), &self.config.screenshot, self.fold_showing());
        crate::spawn::spawn_shell(self, &cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shot_of_the_screen_is_saved_and_copied() {
        let config = ScreenshotConfig { dir: Some("/tmp/it's here".into()), editor: None };
        let cmd = command(ShotTarget::Screen, false, Some("DP-3"), &config, false);
        assert!(cmd.starts_with(r#"dir='/tmp/it'\''s here'; "#), "{cmd}");
        assert!(cmd.contains(r#"grim -o 'DP-3' "$f" && wl-copy"#), "{cmd}");
        assert!(!cmd.contains("slurp") && !cmd.contains("sleep"));
        // Without an editor, `edit` saves too.
        assert_eq!(command(ShotTarget::Screen, true, Some("DP-3"), &config, false), cmd);
        assert!(command(ShotTarget::All, false, None, &config, true).starts_with("sleep 0.3; "));
    }

    #[test]
    fn a_region_goes_to_the_editor() {
        let config = ScreenshotConfig { dir: None, editor: Some("swash --stdin".into()) };
        let cmd = command(ShotTarget::Region, true, Some("eDP-1"), &config, true);
        assert_eq!(cmd, r#"g="$(slurp -d)" || exit; grim -g "$g" - | swash --stdin"#);
    }
}
