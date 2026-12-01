//! Installed plugins: a folder each in `$XDG_DATA_HOME/oppas/plugins/<id>/` with a `plugin.toml`
//! saying what to run. The folder's name is the plugin's id. Finding one starts nothing: it's
//! listed in Settings, off, until it's switched on there (which writes `[plugins.<id>]`).

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// What `plugin.toml` says.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Manifest {
    /// Shown in Settings (the id without one).
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// A Nerd Font glyph: its hub tab and its notifications' icon, until it says otherwise.
    #[serde(default)]
    pub glyph: Option<String>,
    /// A shell command, run in the plugin's folder.
    pub exec: String,
    /// The protocol version it speaks.
    #[serde(default = "first_api")]
    pub api: u32,
    /// Its settings' defaults: what `[plugins.<id>]` doesn't set.
    #[serde(default)]
    pub settings: toml::Table,
}

fn first_api() -> u32 {
    1
}

/// A plugin folder, and its manifest (or why it can't be used).
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    pub id: String,
    pub dir: PathBuf,
    pub manifest: Result<Manifest, String>,
}

impl Installed {
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref().ok()
    }
}

/// Where plugins are installed: `$XDG_DATA_HOME/oppas/plugins` (`~/.local/share/oppas/plugins`).
pub fn plugins_dir() -> PathBuf {
    crate::paths::data_dir().join("plugins")
}

/// `text` as a manifest.
pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let manifest: Manifest = toml::from_str(text).map_err(|err| err.message().to_string())?;
    if manifest.exec.trim().is_empty() {
        return Err("`exec` is empty".into());
    }
    if manifest.api > crate::oppmenu::external::API {
        return Err(format!("it needs plugin api {}; this oppas speaks {}", manifest.api, crate::oppmenu::external::API));
    }
    Ok(manifest)
}

/// Whether `id` can name a plugin: lowercase letters, digits, `-` and `_`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// The plugin folders in `dir` (symbolic links too), by id. Folders without a `plugin.toml`
/// aren't plugins; ones with a bad name or manifest are listed with the reason.
pub fn scan(dir: &Path, builtin: &[&str]) -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<Installed> = entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let manifest_path = dir.join("plugin.toml");
            if !manifest_path.is_file() {
                return None;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            let manifest = if !valid_id(&id) {
                Err(format!("`{id}` can't be a plugin id: use lowercase letters, digits, - and _"))
            } else if builtin.contains(&id.as_str()) {
                Err(format!("`{id}` is a built-in plugin's id"))
            } else {
                std::fs::read_to_string(&manifest_path).map_err(|err| format!("plugin.toml: {err}")).and_then(|t| parse_manifest(&t))
            };
            Some(Installed { id, dir, manifest })
        })
        .collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_parse() {
        let full = parse_manifest(
            r#"
            name = "Fan speed"
            description = "From hwmon"
            glyph = "x"
            exec = "./fan-speed"
            api = 1
            unknown = "ignored"
            [settings]
            units = "krpm"
            "#,
        )
        .unwrap();
        assert_eq!(full.name.as_deref(), Some("Fan speed"));
        assert_eq!(full.exec, "./fan-speed");
        assert_eq!(full.settings.get("units").and_then(|v| v.as_str()), Some("krpm"));
        let minimal = parse_manifest(r#"exec = "python3 main.py""#).unwrap();
        assert_eq!((minimal.name, minimal.api, minimal.settings.len()), (None, 1, 0));
        assert!(parse_manifest(r#"name = "No exec""#).is_err());
        assert!(parse_manifest(r#"exec = "  ""#).is_err());
        assert!(parse_manifest("exec = \"x\"\napi = 99").unwrap_err().contains("api 99"));
        assert!(parse_manifest("exec = ").is_err());
    }

    #[test]
    fn ids() {
        assert!(valid_id("fans"));
        assert!(valid_id("my-plugin_2"));
        assert!(!valid_id("Fans"));
        assert!(!valid_id("a b"));
        assert!(!valid_id(""));
        assert!(!valid_id("x:y"));
    }

    #[test]
    fn folders_are_found() {
        let root = std::env::temp_dir().join(format!("oppas-installed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |dir: &str, text: &str| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("plugin.toml"), text).unwrap();
        };
        write("fans", r#"exec = "./fan-speed""#);
        write("broken", "exec = ");
        write("Bad Name", r#"exec = "x""#);
        write("weather", r#"exec = "x""#);
        std::fs::create_dir_all(root.join("not-a-plugin")).unwrap();
        // A plugin worked on elsewhere, linked in.
        let source = root.join("checkout");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("plugin.toml"), r#"exec = "./run""#).unwrap();
        let plugins = root.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        for dir in ["fans", "broken", "Bad Name", "weather", "not-a-plugin"] {
            std::fs::rename(root.join(dir), plugins.join(dir)).unwrap();
        }
        std::os::unix::fs::symlink(&source, plugins.join("linked")).unwrap();

        let found = scan(&plugins, &["weather"]);
        let ids: Vec<&str> = found.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["Bad Name", "broken", "fans", "linked", "weather"]);
        let get = |id: &str| found.iter().find(|p| p.id == id).unwrap();
        assert_eq!(get("fans").manifest().map(|m| m.exec.as_str()), Some("./fan-speed"));
        assert_eq!(get("linked").manifest().map(|m| m.exec.as_str()), Some("./run"));
        assert!(get("broken").manifest.is_err());
        assert!(get("Bad Name").manifest.as_ref().unwrap_err().contains("can't be a plugin id"));
        assert!(get("weather").manifest.as_ref().unwrap_err().contains("built-in"));
        assert!(scan(&root.join("nowhere"), &[]).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
