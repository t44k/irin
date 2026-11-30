//! `screenshot [screen|region|all] [edit]`: grim (with slurp for a region) saving into the
//! screenshots folder and copying the picture, or with `edit` handing it to the editor. The
//! screens are held still from the moment it's asked for (`render::freeze`) until grim is done.

use crate::config::ScreenshotConfig;
use crate::config::action::ShotTarget;
use crate::state::Oppas;

/// The shell command for a shot of `target`; `output` names the focused screen, and `thaw` is
/// the command that lets the screens move again (once grim is done, or the pick cancelled).
pub fn command(target: ShotTarget, edit: bool, output: Option<&str>, config: &ScreenshotConfig, thaw: &str) -> String {
    let (pick, geometry) = match target {
        ShotTarget::Screen => (String::new(), output.map(|o| format!("-o {} ", quote(o))).unwrap_or_default()),
        // A cancelled pick takes nothing.
        ShotTarget::Region => (format!(r#"g="$(slurp -d)" || {{ {thaw}; exit; }}; "#), r#"-g "$g" "#.to_string()),
        ShotTarget::All => (String::new(), String::new()),
    };
    let editor = config.editor.as_deref().map(str::trim).filter(|e| !e.is_empty());
    if edit && let Some(editor) = editor {
        return format!("{pick}{{ grim {geometry}-; {thaw}; }} | {editor}");
    }
    let dir = match config.dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(dir) => quote(&expand_home(dir)),
        None => r#""$(xdg-user-dir PICTURES 2>/dev/null || echo "$HOME/Pictures")/Screenshots""#.into(),
    };
    format!(
        r#"{pick}dir={dir}; mkdir -p "$dir"; f="$dir/Screenshot_$(date +%Y-%m-%d_%H-%M-%S).png"; grim {geometry}"$f"; ok=$?; {thaw}; [ "$ok" = 0 ] && wl-copy --type image/png < "$f" && notify-send -a Screenshot -i "$f" "Screenshot saved" "Copied, and saved as $f""#
    )
}

/// The command a screenshot's shell runs to let the screens move again: this oppas's
/// `msg screenshot thaw` (children have `$OPPAS_SOCKET`), quiet.
fn thaw_command() -> String {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string())
        .unwrap_or_else(|| "oppas".into());
    format!("{} msg screenshot thaw >/dev/null 2>&1", quote(&exe))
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

impl Oppas {
    pub fn screenshot(&mut self, target: ShotTarget, edit: bool) {
        let output = self.active_output().map(|o| o.name());
        let cmd = command(target, edit, output.as_deref(), &self.config.screenshot, &thaw_command());
        self.freeze_screens();
        crate::spawn::spawn_shell(self, &cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shot_of_the_screen_is_saved_and_copied() {
        let config = ScreenshotConfig { dir: Some("/tmp/it's here".into()), editor: None };
        let cmd = command(ShotTarget::Screen, false, Some("DP-3"), &config, "thaw");
        assert!(cmd.starts_with(r#"dir='/tmp/it'\''s here'; "#), "{cmd}");
        // The screens move again once grim is done, whether it worked or not.
        assert!(cmd.contains(r#"grim -o 'DP-3' "$f"; ok=$?; thaw; [ "$ok" = 0 ] && wl-copy"#), "{cmd}");
        assert!(!cmd.contains("slurp") && !cmd.contains("sleep"));
        // Without an editor, `edit` saves too.
        assert_eq!(command(ShotTarget::Screen, true, Some("DP-3"), &config, "thaw"), cmd);
        assert!(thaw_command().ends_with(" msg screenshot thaw >/dev/null 2>&1"));
    }

    #[test]
    fn a_region_goes_to_the_editor() {
        let config = ScreenshotConfig { dir: None, editor: Some("swash --stdin".into()) };
        let cmd = command(ShotTarget::Region, true, Some("eDP-1"), &config, "thaw");
        assert_eq!(cmd, r#"g="$(slurp -d)" || { thaw; exit; }; { grim -g "$g" -; thaw; } | swash --stdin"#);
    }
}
