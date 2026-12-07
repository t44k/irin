//! Changes made in the settings page, written back into `config.toml`.
//!
//! The file is re-read, edited with toml_edit (comments and layout stay as they are),
//! checked by parsing it like any config, and only then applied and saved. Saving happens on
//! a writer thread: a temporary file next to the config, fsynced, then renamed over it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use anyhow::{Context, bail};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};

/// A value for a config key.
#[derive(Debug, Clone, PartialEq)]
pub enum EditValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<String>),
    /// An array of values of any kind (`[900, "65%"]`).
    Items(Vec<EditValue>),
}

/// One change: a dotted key path (`["menu", "top"]`) set to a value, or removed; or a key of one
/// entry of an array of tables.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigEdit {
    Set(Vec<String>, EditValue),
    Remove(Vec<String>),
    /// In the `[[array]]` entry whose `select.0` key is `select.1` (`[[output]]` with
    /// `match = "eDP-1"`), `key` set to the value; a new entry is appended where none is.
    SetIn { array: Vec<String>, select: (String, String), key: String, value: EditValue },
    /// The `[[array]]` entries whose `select.0` key is `select.1` taken out (the array too, once
    /// empty).
    RemoveIn { array: Vec<String>, select: (String, String) },
    /// In the `[[array]]` entries whose `select.0` key is `select.1`, `key` taken out.
    UnsetIn { array: Vec<String>, select: (String, String), key: String },
    /// In the first `[[array]]` entry whose keys in `select` are all as given (`None`: the key
    /// isn't there), `key` set to the value; a new entry with those keys is appended where none
    /// is. A window rule is told apart by exactly its `app_id` and `title`.
    SetWhere { array: Vec<String>, select: Vec<(String, Option<String>)>, key: String, value: EditValue },
    /// In that entry, `key` taken out.
    UnsetWhere { array: Vec<String>, select: Vec<(String, Option<String>)>, key: String },
    /// That entry taken out (the array too, once empty).
    RemoveWhere { array: Vec<String>, select: Vec<(String, Option<String>)> },
}

impl ConfigEdit {
    pub fn set(path: &[&str], value: EditValue) -> ConfigEdit {
        ConfigEdit::Set(path.iter().map(|s| s.to_string()).collect(), value)
    }

    pub fn remove(path: &[&str]) -> ConfigEdit {
        ConfigEdit::Remove(path.iter().map(|s| s.to_string()).collect())
    }

    pub fn remove_in(array: &[&str], select: (&str, &str)) -> ConfigEdit {
        ConfigEdit::RemoveIn { array: array.iter().map(|s| s.to_string()).collect(), select: (select.0.to_string(), select.1.to_string()) }
    }

    fn select_of(select: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        select.iter().map(|(k, v)| (k.to_string(), v.map(str::to_string))).collect()
    }

    pub fn set_where(array: &[&str], select: &[(&str, Option<&str>)], key: &str, value: EditValue) -> ConfigEdit {
        ConfigEdit::SetWhere { array: array.iter().map(|s| s.to_string()).collect(), select: Self::select_of(select), key: key.to_string(), value }
    }

    pub fn unset_where(array: &[&str], select: &[(&str, Option<&str>)], key: &str) -> ConfigEdit {
        ConfigEdit::UnsetWhere { array: array.iter().map(|s| s.to_string()).collect(), select: Self::select_of(select), key: key.to_string() }
    }

    pub fn remove_where(array: &[&str], select: &[(&str, Option<&str>)]) -> ConfigEdit {
        ConfigEdit::RemoveWhere { array: array.iter().map(|s| s.to_string()).collect(), select: Self::select_of(select) }
    }

    pub fn unset_in(array: &[&str], select: (&str, &str), key: &str) -> ConfigEdit {
        ConfigEdit::UnsetIn {
            array: array.iter().map(|s| s.to_string()).collect(),
            select: (select.0.to_string(), select.1.to_string()),
            key: key.to_string(),
        }
    }

    pub fn set_in(array: &[&str], select: (&str, &str), key: &str, value: EditValue) -> ConfigEdit {
        ConfigEdit::SetIn {
            array: array.iter().map(|s| s.to_string()).collect(),
            select: (select.0.to_string(), select.1.to_string()),
            key: key.to_string(),
            value,
        }
    }
}

fn to_value(value: &EditValue) -> Value {
    match value {
        EditValue::Str(s) => Value::from(s.as_str()),
        EditValue::Int(i) => Value::from(*i),
        EditValue::Float(f) => Value::from(*f),
        EditValue::Bool(b) => Value::from(*b),
        EditValue::List(items) => {
            let mut array = Array::new();
            for item in items {
                array.push(item.as_str());
            }
            Value::Array(array)
        }
        EditValue::Items(items) => {
            let mut array = Array::new();
            for item in items {
                array.push(to_value(item));
            }
            Value::Array(array)
        }
    }
}

/// Applies `edits` to the TOML `text`, keeping everything else as written.
pub fn apply(text: &str, edits: &[ConfigEdit]) -> anyhow::Result<String> {
    let mut doc: DocumentMut = text.parse().context("the config file doesn't parse")?;
    for edit in edits {
        match edit {
            ConfigEdit::Set(path, value) => {
                let (key, tables) = path.split_last().context("empty key path")?;
                set_value(table_at(doc.as_table_mut(), tables)?, key, value);
            }
            ConfigEdit::SetIn { array, select, key, value } => {
                let (name, tables) = array.split_last().context("empty key path")?;
                let table = table_at(doc.as_table_mut(), tables)?;
                let item = table.entry(name).or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
                let Item::ArrayOfTables(entries) = item else {
                    bail!("`{name}` is not written as [[{name}]] tables");
                };
                let (field, wanted) = select;
                let found = entries.iter().position(|t| t.get(field).and_then(|v| v.as_str()) == Some(wanted.as_str()));
                let index = match found {
                    Some(index) => index,
                    None => {
                        let mut entry = Table::new();
                        entry.insert(field, Item::Value(Value::from(wanted.as_str())));
                        entries.push(entry);
                        entries.len() - 1
                    }
                };
                set_value(entries.get_mut(index).context("array entry")?, key, value);
            }
            ConfigEdit::Remove(path) => {
                let (key, tables) = path.split_last().context("empty key path")?;
                if let Ok(table) = table_at(doc.as_table_mut(), tables) {
                    table.remove(key);
                }
            }
            ConfigEdit::RemoveIn { array, select } => {
                let (name, tables) = array.split_last().context("empty key path")?;
                let Some(table) = existing_table(doc.as_table_mut(), tables) else { continue };
                let Some(Item::ArrayOfTables(entries)) = table.get_mut(name) else { continue };
                let (field, wanted) = select;
                entries.retain(|t| t.get(field).and_then(|v| v.as_str()) != Some(wanted.as_str()));
                if entries.is_empty() {
                    table.remove(name);
                }
            }
            ConfigEdit::SetWhere { array, select, key, value } => {
                let (name, tables) = array.split_last().context("empty key path")?;
                let table = table_at(doc.as_table_mut(), tables)?;
                let item = table.entry(name).or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
                let Item::ArrayOfTables(entries) = item else {
                    bail!("`{name}` is not written as [[{name}]] tables");
                };
                let found = entries.iter().position(|t| selected(t, select));
                let index = match found {
                    Some(index) => index,
                    None => {
                        let mut entry = Table::new();
                        for (field, wanted) in select {
                            if let Some(wanted) = wanted {
                                entry.insert(field, Item::Value(Value::from(wanted.as_str())));
                            }
                        }
                        entries.push(entry);
                        entries.len() - 1
                    }
                };
                set_value(entries.get_mut(index).context("array entry")?, key, value);
            }
            ConfigEdit::UnsetWhere { array, select, key } => {
                let (name, tables) = array.split_last().context("empty key path")?;
                let Some(table) = existing_table(doc.as_table_mut(), tables) else { continue };
                let Some(Item::ArrayOfTables(entries)) = table.get_mut(name) else { continue };
                if let Some(entry) = entries.iter_mut().find(|t| selected(t, select)) {
                    entry.remove(key);
                }
            }
            ConfigEdit::RemoveWhere { array, select } => {
                let (name, tables) = array.split_last().context("empty key path")?;
                let Some(table) = existing_table(doc.as_table_mut(), tables) else { continue };
                let Some(Item::ArrayOfTables(entries)) = table.get_mut(name) else { continue };
                let found = entries.iter().position(|t| selected(t, select));
                if let Some(index) = found {
                    entries.remove(index);
                }
                if entries.is_empty() {
                    table.remove(name);
                }
            }
            ConfigEdit::UnsetIn { array, select, key } => {
                let (name, tables) = array.split_last().context("empty key path")?;
                let Some(table) = existing_table(doc.as_table_mut(), tables) else { continue };
                let Some(Item::ArrayOfTables(entries)) = table.get_mut(name) else { continue };
                let (field, wanted) = select;
                for entry in entries.iter_mut().filter(|t| t.get(field).and_then(|v| v.as_str()) == Some(wanted.as_str())) {
                    entry.remove(key);
                }
            }
        }
    }
    Ok(doc.to_string())
}

/// Whether an array entry has exactly the keys `select` asks for (`None`: without that key).
fn selected(table: &Table, select: &[(String, Option<String>)]) -> bool {
    select.iter().all(|(field, wanted)| table.get(field).and_then(|v| v.as_str()) == wanted.as_deref())
}

/// Sets `key` in `table`, keeping an existing value's comments and spacing.
fn set_value(table: &mut Table, key: &str, value: &EditValue) {
    match table.get_mut(key) {
        Some(Item::Value(existing)) => {
            let decor = existing.decor().clone();
            *existing = to_value(value);
            *existing.decor_mut() = decor;
        }
        _ => {
            table.insert(key, Item::Value(to_value(value)));
        }
    }
}

/// The table at `path`, if it's there.
fn existing_table<'a>(root: &'a mut Table, path: &[String]) -> Option<&'a mut Table> {
    let mut table = root;
    for name in path {
        table = table.get_mut(name)?.as_table_mut()?;
    }
    Some(table)
}

/// The table at `path`, created (as a `[section]`) where missing.
fn table_at<'a>(root: &'a mut Table, path: &[String]) -> anyhow::Result<&'a mut Table> {
    let mut table = root;
    for name in path {
        let item = table.entry(name).or_insert_with(|| {
            let mut new = Table::new();
            new.set_implicit(false);
            Item::Table(new)
        });
        table = match item {
            Item::Table(t) => t,
            _ => bail!("`{name}` is not a table"),
        };
    }
    Ok(table)
}

pub fn text_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Saves config texts off the event loop, newest wins.
pub struct ConfigWriter {
    sender: Option<mpsc::Sender<(PathBuf, String)>>,
    /// The text last handed over, until it's on disk: edits made meanwhile build on it, not on
    /// the file (which doesn't have it yet).
    unsaved: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

impl ConfigWriter {
    pub fn new() -> ConfigWriter {
        let (sender, queue) = mpsc::channel::<(PathBuf, String)>();
        let unsaved = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let pending = unsaved.clone();
        let spawned = std::thread::Builder::new().name("oppas-config".into()).spawn(move || {
            crate::priority::background();
            let mut backed_up = false;
            while let Ok(mut job) = queue.recv() {
                while let Ok(newer) = queue.try_recv() {
                    job = newer;
                }
                let (path, text) = job;
                match save(&path, &text, &mut backed_up) {
                    Ok(()) => {
                        // Unless a newer one came meanwhile, the file has it all now.
                        let mut pending = pending.lock().unwrap();
                        if pending.as_deref() == Some(text.as_str()) {
                            *pending = None;
                        }
                    }
                    Err(err) => {
                        tracing::warn!("couldn't save {}: {err:#}", path.display());
                        crate::spawn::notify("oppas: settings not saved", &format!("{err:#}"));
                    }
                }
            }
        });
        if spawned.is_err() {
            tracing::warn!("no config writer thread; settings changes won't be saved");
        }
        ConfigWriter { sender: spawned.ok().map(|_| sender), unsaved }
    }

    pub fn save(&self, path: &Path, text: String) {
        if let Some(sender) = &self.sender {
            *self.unsaved.lock().unwrap() = Some(text.clone());
            let _ = sender.send((path.to_path_buf(), text));
        }
    }

    /// The config text an edit builds on: the one still being saved, else the file's.
    fn current(&self, path: &Path) -> anyhow::Result<String> {
        if let Some(text) = self.unsaved.lock().unwrap().clone() {
            return Ok(text);
        }
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
    }
}

/// Atomically replaces the file behind `path` (following a symlink) with `text`, keeping its
/// permissions. The first save of a session keeps a copy of the original.
fn save(path: &Path, text: &str, backed_up: &mut bool) -> anyhow::Result<()> {
    use std::io::Write;
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target.parent().context("the config has no directory")?;
    let name = target.file_name().context("the config has no file name")?.to_string_lossy().into_owned();
    if !*backed_up && target.exists() {
        std::fs::copy(&target, dir.join(format!("{name}.bak-oppas"))).context("backing up the config")?;
        *backed_up = true;
    }
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    file.write_all(text.as_bytes())?;
    if let Ok(meta) = std::fs::metadata(&target) {
        let _ = file.set_permissions(meta.permissions());
    }
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, &target).with_context(|| format!("replacing {}", target.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# my config\n\n[menu]\n# the lanes\ntop = [\"workspace\"]   # keep this\nheight = 64\n\n[lock]\nidle_timeout = 300\n";

    #[test]
    fn a_rule_is_edited_by_its_exact_selector() {
        let text = "# rules\n[[window_rule]]\napp_id = \"^foo$\"\nworkspace = \"special\"   # mine\n\n[[window_rule]]\napp_id = \"^foo$\"\ntitle = \"Settings\"\n\n[[window_rule]]\ntitle = \"^Bar$\"\n";
        let rules = ["window_rule"];
        let both = [("app_id", Some("^foo$")), ("title", Some("Settings"))];
        let out = apply(text, &[ConfigEdit::set_where(&rules, &both, "floating", EditValue::Bool(true))]).unwrap();
        assert!(out.contains("title = \"Settings\"\nfloating = true"), "the second rule, not the first with the same app id: {out}");
        let only_app = [("app_id", Some("^foo$")), ("title", None)];
        let out = apply(&out, &[ConfigEdit::set_where(&rules, &only_app, "size", EditValue::List(vec!["900".into(), "600".into()]))]).unwrap();
        assert!(out.contains("workspace = \"special\"   # mine\nsize"), "the first one, comments kept: {out}");
        let title_only = [("app_id", None), ("title", Some("^Bar$"))];
        let out = apply(&out, &[ConfigEdit::unset_where(&rules, &only_app, "size"), ConfigEdit::remove_where(&rules, &title_only)]).unwrap();
        assert!(!out.contains("^Bar$") && !out.contains("size"), "{out}");
        let new = [("app_id", Some("^new$")), ("title", None)];
        let out = apply(&out, &[ConfigEdit::set_where(&rules, &new, "floating", EditValue::Bool(true))]).unwrap();
        assert!(out.ends_with("[[window_rule]]\napp_id = \"^new$\"\nfloating = true\n"), "appended: {out}");
    }

    #[test]
    fn keys_in_array_entries_are_removed() {
        let text = "[[input.device]]\nname = \"Mouse A\"\nnatural_scroll = true  # mine\noutput = \"eDP-1\"\n\n[[input.device]]\nname = \"B\"\nnatural_scroll = true\n";
        let out = apply(text, &[ConfigEdit::unset_in(&["input", "device"], ("name", "Mouse A"), "natural_scroll")]).unwrap();
        assert_eq!(out, "[[input.device]]\nname = \"Mouse A\"\noutput = \"eDP-1\"\n\n[[input.device]]\nname = \"B\"\nnatural_scroll = true\n");
    }

    #[test]
    fn array_entries_are_removed() {
        let text = "# mine\n[notifications]\ntimeout = 5\n\n[[notifications.app]]\nmatch = \"a\"\nmode = \"mute\"\n\n# keep me\n[[notifications.app]]\nmatch = \"b\"\nmode = \"temporary\"\n";
        let out = apply(text, &[ConfigEdit::remove_in(&["notifications", "app"], ("match", "a"))]).unwrap();
        assert!(!out.contains("\"a\"") && out.contains("\"b\"") && out.contains("# mine"), "{out}");
        let same = apply(&out, &[ConfigEdit::remove_in(&["notifications", "app"], ("match", "zzz"))]).unwrap();
        assert_eq!(same, out, "nothing to take out");
        let none = apply(&out, &[ConfigEdit::remove_in(&["notifications", "app"], ("match", "b"))]).unwrap();
        assert!(!none.contains("notifications.app") && none.contains("timeout = 5"), "the array goes once empty: {none}");
        assert_eq!(apply("", &[ConfigEdit::remove_in(&["notifications", "app"], ("match", "a"))]).unwrap(), "", "nothing there");
    }

    #[test]
    fn edits_keep_comments_and_layout() {
        let edits = [
            ConfigEdit::set(&["menu", "top"], EditValue::List(vec!["workspace".into(), "cpu".into()])),
            ConfigEdit::set(&["idle", "lock"], EditValue::Int(600)),
            ConfigEdit::remove(&["lock", "idle_timeout"]),
        ];
        let out = apply(TEXT, &edits).unwrap();
        assert!(out.starts_with("# my config\n"), "{out}");
        assert!(out.contains("# the lanes\ntop = [\"workspace\", \"cpu\"]   # keep this\n"), "{out}");
        assert!(out.contains("height = 64"));
        assert!(out.contains("[idle]\nlock = 600\n"), "{out}");
        assert!(!out.contains("idle_timeout"));
        // Applying the same edits again changes nothing.
        assert_eq!(apply(&out, &edits).unwrap(), out);
    }

    #[test]
    fn array_entries_are_edited_or_appended() {
        let text = "[general]\nmod = \"super\"\n\n# the laptop\n[[output]]\nmatch = \"eDP-1\"\nscale = 1.5   # sharp\n\n[input.keyboard]\nlayout = \"us\"\n";
        let edits = [
            ConfigEdit::set_in(&["output"], ("match", "eDP-1"), "night", EditValue::Bool(false)),
            ConfigEdit::set_in(&["output"], ("match", "desc:Dell U2720Q"), "touch", EditValue::Bool(false)),
            ConfigEdit::set_in(&["input", "device"], ("name", "elan-touchscreen"), "output", EditValue::Str("DP-3".into())),
        ];
        let out = apply(text, &edits).unwrap();
        assert!(out.contains("# the laptop\n[[output]]\nmatch = \"eDP-1\"\nscale = 1.5   # sharp\nnight = false\n"), "{out}");
        assert!(out.contains("[[output]]\nmatch = \"desc:Dell U2720Q\"\ntouch = false\n"), "{out}");
        assert!(out.contains("[[input.device]]\nname = \"elan-touchscreen\"\noutput = \"DP-3\"\n"), "{out}");
        let config = crate::config::Config::parse(&out, None).unwrap();
        assert_eq!(config.output.len(), 2);
        assert_eq!(config.output[0].night, Some(false));
        assert_eq!(config.output[0].scale, Some(1.5));
        assert_eq!(config.device_config("ELAN Touchscreen").and_then(|d| d.output.as_deref()), Some("DP-3"));
        // The same again changes nothing.
        assert_eq!(apply(&out, &edits).unwrap(), out);
        // Inline arrays aren't rewritten.
        assert!(apply("output = [{ match = \"eDP-1\" }]\n", &edits[..1]).is_err());
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(apply("[menu\n", &[ConfigEdit::set(&["menu", "height"], EditValue::Int(1))]).is_err());
        assert!(apply("menu = 1\n", &[ConfigEdit::set(&["menu", "height"], EditValue::Int(1))]).is_err());
    }

    #[test]
    fn saving_is_atomic_and_backs_up_once() {
        let dir = std::env::temp_dir().join(format!("oppas-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.toml");
        std::fs::write(&real, "a = 1\n").unwrap();
        let link = dir.join("config.toml");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut backed_up = false;
        save(&link, "a = 2\n", &mut backed_up).unwrap();
        save(&link, "a = 3\n", &mut backed_up).unwrap();
        // The symlink survives and points at the new content; the backup has the original.
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "a = 3\n");
        assert_eq!(std::fs::read_to_string(dir.join("real.toml.bak-oppas")).unwrap(), "a = 1\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}

impl crate::state::Oppas {
    /// Applies settings-page edits: to the file (re-read now, so hand edits survive; or the text
    /// still being saved, so quick changes in a row all stay), checked like any config, then in
    /// memory at once and on disk in the background.
    pub fn edit_config(&mut self, edits: &[ConfigEdit]) {
        let path = self.config_path.clone();
        let edited = self
            .config_writer
            .current(&path)
            .and_then(|text| apply(&text, edits))
            .and_then(|text| {
                let config = super::Config::parse(&text, self.mod_override).context("the change would make the config invalid")?;
                Ok((text, config))
            });
        match edited {
            Ok((text, config)) => {
                // The file watcher will see our own write; it has nothing new to apply.
                self.config_echo.push(text_hash(&text));
                // Should the watcher miss some, don't keep them forever.
                if self.config_echo.len() > 32 {
                    self.config_echo.remove(0);
                }
                self.apply_config(config);
                self.config_writer.save(&path, text);
            }
            Err(err) => self.panel_error(format!("Settings not saved: {err:#}")),
        }
    }
}
