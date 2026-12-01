//! The installed applications, from the `.desktop` files in the XDG data directories.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// Desktop file id, e.g. `org.kde.dolphin.desktop`.
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub keywords: Vec<String>,
    /// The command line with field codes removed.
    pub exec: String,
    pub icon: Option<String>,
    pub terminal: bool,
    pub categories: Vec<String>,
    /// The app id its windows get, when it differs from the file name.
    pub wm_class: Option<String>,
}

impl App {
    /// The program name of the command (for matching `code` against "Visual Studio Code").
    pub fn binary(&self) -> &str {
        let first = self.exec.split_whitespace().find(|w| !w.contains('=') && *w != "env").unwrap_or("");
        first.rsplit('/').next().unwrap_or(first).trim_matches('"')
    }
}

/// `$XDG_DATA_HOME/applications` first, then each `$XDG_DATA_DIRS/applications`.
pub fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![data_home.join("applications")];
    for dir in data_dirs.split(':').filter(|d| d.starts_with('/')) {
        let dir = PathBuf::from(dir).join("applications");
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// The applications to show, rescanned when a directory changed.
#[derive(Debug, Default)]
pub struct AppIndex {
    pub apps: Vec<App>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
}

impl AppIndex {
    /// The app whose windows have `app_id`: by its desktop file name, StartupWMClass or program.
    pub fn find(&self, app_id: &str) -> Option<&App> {
        let wanted = app_id.to_lowercase();
        let by = |f: &dyn Fn(&App) -> bool| self.apps.iter().find(|a| f(a));
        by(&|a| a.id.strip_suffix(".desktop").unwrap_or(&a.id).to_lowercase() == wanted)
            .or_else(|| by(&|a| a.wm_class.as_ref().is_some_and(|c| c.to_lowercase() == wanted)))
            .or_else(|| by(&|a| a.binary().to_lowercase() == wanted))
    }

    /// Rescans if any application directory changed since the last scan. Returns whether it did.
    pub fn refresh(&mut self) -> bool {
        let dirs = application_dirs();
        let stamps: Vec<(PathBuf, Option<SystemTime>)> =
            dirs.iter().map(|d| (d.clone(), fs::metadata(d).and_then(|m| m.modified()).ok())).collect();
        if !self.apps.is_empty() && stamps == self.stamps {
            return false;
        }
        let desktops = current_desktops();
        let locales = locale_keys();
        self.apps = scan(&dirs, &desktops, &locales);
        self.stamps = stamps;
        true
    }
}

fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_else(|_| "oppas".into())
        .split(':')
        .map(|s| s.to_string())
        .collect()
}

/// `Name[xx_YY]` keys to try, most specific first, from the message locale.
fn locale_keys() -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let locale = locale.split(['.', '@']).next().unwrap_or("");
    let mut keys = Vec::new();
    if !locale.is_empty() && locale != "C" && locale != "POSIX" {
        keys.push(locale.to_string());
        if let Some((lang, _)) = locale.split_once('_') {
            keys.push(lang.to_string());
        }
    }
    keys
}

fn scan(dirs: &[PathBuf], desktops: &[String], locales: &[String]) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect_desktop_files(dir, dir, 0, &mut files);
        files.sort();
        for (id, path) in files {
            // The first file with an id wins, even when it hides the app.
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            if let Some(app) = parse_entry(&id, &text, desktops, locales) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_cached_key(|a| a.name.to_lowercase());
    apps
}

fn collect_desktop_files(root: &Path, dir: &Path, depth: u32, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 3 {
                collect_desktop_files(root, &path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "desktop")
            && let Ok(rel) = path.strip_prefix(root)
        {
            // Subdirectories become part of the id: kde4/foo.desktop is kde4-foo.desktop.
            out.push((rel.to_string_lossy().replace('/', "-"), path));
        }
    }
}

/// Parses a desktop entry; `None` when it isn't an application to show here.
pub fn parse_entry(id: &str, text: &str, desktops: &[String], locales: &[String]) -> Option<App> {
    let mut fields: HashMap<&str, &str> = HashMap::new();
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            fields.entry(key.trim()).or_insert(value.trim());
        }
    }
    let get = |key: &str| fields.get(key).copied();
    let localized = |key: &str| {
        locales
            .iter()
            .find_map(|l| fields.get(format!("{key}[{l}]").as_str()).copied())
            .or_else(|| get(key))
            .map(unescape)
    };
    let flag = |key: &str| get(key) == Some("true");
    let list = |value: Option<&str>| -> Vec<String> {
        value.map(|v| v.split(';').filter(|s| !s.is_empty()).map(unescape).collect()).unwrap_or_default()
    };

    if get("Type") != Some("Application") || flag("NoDisplay") || flag("Hidden") {
        return None;
    }
    let only = list(get("OnlyShowIn"));
    if !only.is_empty() && !only.iter().any(|d| desktops.contains(d)) {
        return None;
    }
    if list(get("NotShowIn")).iter().any(|d| desktops.contains(d)) {
        return None;
    }
    if let Some(try_exec) = get("TryExec")
        && !is_executable(try_exec)
    {
        return None;
    }
    let exec = strip_field_codes(get("Exec")?);
    if exec.is_empty() {
        return None;
    }
    Some(App {
        id: id.to_string(),
        name: localized("Name")?,
        generic_name: localized("GenericName"),
        comment: localized("Comment"),
        keywords: locales
            .iter()
            .find_map(|l| fields.get(format!("Keywords[{l}]").as_str()).copied())
            .or_else(|| get("Keywords"))
            .map(|k| list(Some(k)))
            .unwrap_or_default(),
        exec,
        icon: get("Icon").filter(|i| !i.is_empty()).map(str::to_string),
        terminal: flag("Terminal"),
        categories: list(get("Categories")),
        wm_class: get("StartupWMClass").filter(|c| !c.is_empty()).map(str::to_string),
    })
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => (),
        }
    }
    out
}

/// Removes `%f`-style field codes (they stand for files and URLs we never pass).
pub fn strip_field_codes(exec: &str) -> String {
    let mut out = String::with_capacity(exec.len());
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('%') => out.push('%'),
                Some(_) | None => (),
            }
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_executable(program: &str) -> bool {
    let check = |path: &Path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if program.contains('/') {
        return check(Path::new(program));
    }
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| check(&dir.join(program))))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Option<App> {
        parse_entry("test.desktop", text, &["oppas".into()], &["hu_HU".into(), "hu".into()])
    }

    #[test]
    fn parses_an_application() {
        let app = parse(
            "[Desktop Entry]\nType=Application\nName=Files\nName[hu]=Fájlok\nGenericName=File Manager\n\
             Keywords=folder;explorer;\nExec=dolphin %u\nIcon=system-file-manager\n\
             [Desktop Action new]\nName=New Window\nExec=dolphin --new-window\n",
        )
        .unwrap();
        assert_eq!(app.name, "Fájlok");
        assert_eq!(app.generic_name.as_deref(), Some("File Manager"));
        assert_eq!(app.keywords, vec!["folder", "explorer"]);
        assert_eq!(app.exec, "dolphin");
        assert_eq!(app.binary(), "dolphin");
        assert_eq!(app.icon.as_deref(), Some("system-file-manager"));
        assert!(!app.terminal);
    }

    #[test]
    fn hides_what_should_not_show() {
        let base = "[Desktop Entry]\nType=Application\nName=X\nExec=x\n";
        assert!(parse(base).is_some());
        assert!(parse(&format!("{base}NoDisplay=true\n")).is_none());
        assert!(parse(&format!("{base}Hidden=true\n")).is_none());
        assert!(parse(&format!("{base}OnlyShowIn=KDE;GNOME;\n")).is_none());
        assert!(parse(&format!("{base}OnlyShowIn=oppas;\n")).is_some());
        assert!(parse(&format!("{base}NotShowIn=oppas;\n")).is_none());
        assert!(parse(&format!("{base}TryExec=/nonexistent/binary\n")).is_none());
        assert!(parse("[Desktop Entry]\nType=Link\nName=X\nURL=https://example.com\n").is_none());
    }

    #[test]
    fn field_codes_and_terminals() {
        assert_eq!(strip_field_codes("code --unity-launch %F"), "code --unity-launch");
        assert_eq!(strip_field_codes("app --percent 100%% %U"), "app --percent 100%");
        assert_eq!(strip_field_codes("\"/opt/My App/run\" %f"), "\"/opt/My App/run\"");
        let app = parse("[Desktop Entry]\nType=Application\nName=htop\nExec=htop\nTerminal=true\n").unwrap();
        assert!(app.terminal);
        let env = parse("[Desktop Entry]\nType=Application\nName=E\nExec=env FOO=1 /usr/bin/thing --x\n").unwrap();
        assert_eq!(env.binary(), "thing");
    }
}
