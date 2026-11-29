//! The desktop's own theme: its accent color and dark/light preference, read from the files
//! GTK and KDE apps use (D-Bus portals come later).

use std::path::Path;

use crate::config::Color;

/// The accent: GTK 4's, then GTK 3's `accent_bg_color`/`accent_color`, then KDE's.
pub fn accent_color(config_home: &Path) -> Option<Color> {
    ["gtk-4.0/gtk.css", "gtk-3.0/gtk.css"]
        .iter()
        .find_map(|file| gtk_accent(&config_home.join(file)))
        .or_else(|| {
            let text = std::fs::read_to_string(config_home.join("kdeglobals")).ok()?;
            kde_accent(&text)
        })
}

/// Whether the desktop prefers dark, from `gsettings` (what GTK and the portal report).
pub fn prefers_dark() -> Option<bool> {
    let output = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .ok()?;
    match String::from_utf8_lossy(&output.stdout).trim().trim_matches('\'') {
        "prefer-dark" => Some(true),
        "prefer-light" | "default" => Some(false),
        _ => None,
    }
}

fn gtk_accent(css: &Path) -> Option<Color> {
    let mut defines = Vec::new();
    collect_gtk_defines(css, 0, &mut defines);
    let lookup = |name: &str| defines.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    let resolve = |name: &str| -> Option<Color> {
        // One level of `@other` indirection, as themes alias their palette entries.
        let value = lookup(name)?;
        let value = match value.strip_prefix('@') {
            Some(other) => lookup(other)?,
            None => value,
        };
        parse_css_color(&value)
    };
    resolve("accent_bg_color").or_else(|| resolve("accent_color"))
}

/// `@define-color name value;` lines of `css` and of the files it `@import`s (two levels).
fn collect_gtk_defines(css: &Path, depth: u32, out: &mut Vec<(String, String)>) {
    let Ok(text) = std::fs::read_to_string(css) else { return };
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("@import") {
            if depth >= 2 {
                continue;
            }
            let target = rest
                .trim()
                .trim_start_matches("url(")
                .trim_end_matches(';')
                .trim_end_matches(')')
                .trim_matches(|c| c == '"' || c == '\'');
            let target = target.strip_prefix("file://").unwrap_or(target);
            let path = css.parent().map(|dir| dir.join(target)).unwrap_or_else(|| target.into());
            collect_gtk_defines(&path, depth + 1, out);
        } else if let Some(rest) = line.strip_prefix("@define-color") {
            let mut parts = rest.trim().trim_end_matches(';').splitn(2, char::is_whitespace);
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                out.push((name.to_string(), value.trim().to_string()));
            }
        }
    }
}

/// `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(r, g, b)` or `rgba(r, g, b, a)`.
fn parse_css_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        let hex = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.to_string() };
        return Color::try_from(hex).ok();
    }
    let inner = value.strip_prefix("rgba(").or_else(|| value.strip_prefix("rgb("))?.strip_suffix(')')?;
    let parts: Vec<f32> = inner.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    match parts[..] {
        [r, g, b] => Some(Color([r / 255.0, g / 255.0, b / 255.0, 1.0])),
        [r, g, b, a] => Some(Color([r / 255.0, g / 255.0, b / 255.0, a])),
        _ => None,
    }
}

/// `[General] AccentColor=r,g,b`, else the selection color of the active scheme.
fn kde_accent(text: &str) -> Option<Color> {
    let mut section = "";
    let (mut accent, mut selection) = (None, None);
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let rgb = || -> Option<Color> {
            let parts: Vec<f32> = value.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
            let [r, g, b] = parts[..] else { return None };
            Some(Color([r / 255.0, g / 255.0, b / 255.0, 1.0]))
        };
        match (section, key.trim()) {
            ("General", "AccentColor") => accent = rgb(),
            ("Colors:Selection", "BackgroundNormal") => selection = rgb(),
            _ => {}
        }
    }
    accent.or(selection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gtk_accent_follows_imports_and_aliases() {
        let dir = std::env::temp_dir().join(format!("lebedia-gtk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("gtk-4.0")).unwrap();
        std::fs::write(dir.join("gtk-4.0/gtk.css"), "@import url(\"theme.css\");\n").unwrap();
        std::fs::write(
            dir.join("gtk-4.0/theme.css"),
            "@define-color red_3 #ffb4ab;\n@define-color accent_color #000000;\n@define-color accent_bg_color @red_3;\n",
        )
        .unwrap();
        assert_eq!(accent_color(&dir).map(Color::to_hex).as_deref(), Some("#ffb4ab"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn kde_accent_and_selection() {
        let text = "[Colors:Selection]\nBackgroundNormal=255,180,171\n\n[General]\nColorScheme=noctalia\n";
        assert_eq!(kde_accent(text).map(Color::to_hex).as_deref(), Some("#ffb4ab"));
        let text = "[General]\nAccentColor=61,174,233\n[Colors:Selection]\nBackgroundNormal=1,2,3\n";
        assert_eq!(kde_accent(text).map(Color::to_hex).as_deref(), Some("#3daee9"));
        assert_eq!(parse_css_color("rgb(255, 0, 0)").map(Color::to_hex).as_deref(), Some("#ff0000"));
        assert_eq!(parse_css_color("#f00").map(Color::to_hex).as_deref(), Some("#ff0000"));
    }
}
