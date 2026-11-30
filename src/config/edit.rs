//! Changes made in the settings page, written back into `config.toml`.
//!
//! The file is re-read, edited with toml_edit (comments and layout stay as they are),
//! checked by parsing it like any config, and only then applied and saved. Saving happens on
//! a writer thread: a temporary file next to the config, fsynced, then renamed over it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use anyhow::{Context, bail};
use toml_edit::{Array, DocumentMut, Item, Table, Value};

/// A value for a config key.
#[derive(Debug, Clone, PartialEq)]
pub enum EditValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<String>),
}

/// One change: a dotted key path (`["menu", "top"]`) set to a value, or removed.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigEdit {
    Set(Vec<String>, EditValue),
    Remove(Vec<String>),
}

impl ConfigEdit {
    pub fn set(path: &[&str], value: EditValue) -> ConfigEdit {
        ConfigEdit::Set(path.iter().map(|s| s.to_string()).collect(), value)
    }

    pub fn remove(path: &[&str]) -> ConfigEdit {
        ConfigEdit::Remove(path.iter().map(|s| s.to_string()).collect())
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
    }
}

/// Applies `edits` to the TOML `text`, keeping everything else as written.
pub fn apply(text: &str, edits: &[ConfigEdit]) -> anyhow::Result<String> {
    let mut doc: DocumentMut = text.parse().context("the config file doesn't parse")?;
    for edit in edits {
        match edit {
            ConfigEdit::Set(path, value) => {
                let (key, tables) = path.split_last().context("empty key path")?;
                let table = table_at(doc.as_table_mut(), tables)?;
                match table.get_mut(key) {
                    // Replace the value only, so its comments and spacing stay.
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
            ConfigEdit::Remove(path) => {
                let (key, tables) = path.split_last().context("empty key path")?;
                if let Ok(table) = table_at(doc.as_table_mut(), tables) {
                    table.remove(key);
                }
            }
        }
    }
    Ok(doc.to_string())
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
}

impl ConfigWriter {
    pub fn new() -> ConfigWriter {
        let (sender, queue) = mpsc::channel::<(PathBuf, String)>();
        let spawned = std::thread::Builder::new().name("lebedia-config".into()).spawn(move || {
            crate::priority::background();
            let mut backed_up = false;
            while let Ok(mut job) = queue.recv() {
                while let Ok(newer) = queue.try_recv() {
                    job = newer;
                }
                let (path, text) = job;
                if let Err(err) = save(&path, &text, &mut backed_up) {
                    tracing::warn!("couldn't save {}: {err:#}", path.display());
                    crate::spawn::notify("lebedia: settings not saved", &format!("{err:#}"));
                }
            }
        });
        if spawned.is_err() {
            tracing::warn!("no config writer thread; settings changes won't be saved");
        }
        ConfigWriter { sender: spawned.ok().map(|_| sender) }
    }

    pub fn save(&self, path: &Path, text: String) {
        if let Some(sender) = &self.sender {
            let _ = sender.send((path.to_path_buf(), text));
        }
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
        std::fs::copy(&target, dir.join(format!("{name}.bak-lebedia"))).context("backing up the config")?;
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
    fn broken_files_are_refused() {
        assert!(apply("[menu\n", &[ConfigEdit::set(&["menu", "height"], EditValue::Int(1))]).is_err());
        assert!(apply("menu = 1\n", &[ConfigEdit::set(&["menu", "height"], EditValue::Int(1))]).is_err());
    }

    #[test]
    fn saving_is_atomic_and_backs_up_once() {
        let dir = std::env::temp_dir().join(format!("lebedia-edit-{}", std::process::id()));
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
        assert_eq!(std::fs::read_to_string(dir.join("real.toml.bak-lebedia")).unwrap(), "a = 1\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}

impl crate::state::Lebedia {
    /// Applies settings-page edits: to the file (re-read now, so hand edits survive), checked
    /// like any config, then in memory at once and on disk in the background.
    pub fn edit_config(&mut self, edits: &[ConfigEdit]) {
        let path = self.config_path.clone();
        let edited = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))
            .and_then(|text| apply(&text, edits))
            .and_then(|text| {
                let config = super::Config::parse(&text, self.mod_override).context("the change would make the config invalid")?;
                Ok((text, config))
            });
        match edited {
            Ok((text, config)) => {
                // The file watcher will see our own write; it has nothing new to apply.
                self.config_echo = Some(text_hash(&text));
                self.apply_config(config);
                self.config_writer.save(&path, text);
            }
            Err(err) => self.panel_error(format!("Settings not saved: {err:#}")),
        }
    }
}
