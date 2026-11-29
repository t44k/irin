//! The notification history on disk, so it survives a restart: `notifications.json` in lebedia's
//! state directory (`~/.local/state/lebedia`), with pictures that came as pixels saved beside it
//! as PNGs (`notifications/<id>.png`). Written a moment after each change, readable only by you.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::services::state::{Notification, NotifyImage};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// The next id to hand out, so new notifications never take restored ones' ids.
    pub next_id: u32,
    pub dnd: bool,
    pub unread: usize,
    /// Newest first.
    pub list: Vec<Notification>,
}

pub fn file() -> PathBuf {
    crate::paths::state_dir().join("notifications.json")
}

pub fn image_dir() -> PathBuf {
    crate::paths::state_dir().join("notifications")
}

/// `text` as a history: restored notifications can't reach their apps any more (those went
/// with the session), so their actions go.
pub fn parse(text: &str) -> serde_json::Result<History> {
    let mut history: History = serde_json::from_str(text)?;
    history.list.retain(|n| !n.transient);
    for n in &mut history.list {
        n.actions.clear();
        n.resident = false;
    }
    let top = history.list.iter().map(|n| n.id).max().unwrap_or(0);
    history.next_id = history.next_id.max(top.saturating_add(1)).max(1);
    history.unread = history.unread.min(history.list.len());
    Ok(history)
}

/// The saved history (empty when there's none, or it can't be read).
pub fn load() -> History {
    let history = match std::fs::read_to_string(file()) {
        Ok(text) => parse(&text).unwrap_or_else(|err| {
            tracing::warn!("notification history unreadable ({err}); starting afresh");
            History::default()
        }),
        Err(_) => History::default(),
    };
    prune_images(&history.list);
    history
}

/// Writes the history whole: to a private file beside it first, then renamed over it.
pub fn save(history: &History) -> std::io::Result<()> {
    let path = file();
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let tmp = dir.join(".notifications.json.tmp");
    let mut out = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    out.write_all(&serde_json::to_vec(history)?)?;
    out.sync_all()?;
    std::fs::rename(&tmp, &path)
}

/// A picture that came as pixels (premultiplied B, G, R, A), as a PNG beside the history.
pub fn save_image(id: u32, width: u32, height: u32, bgra: &[u8]) -> Option<PathBuf> {
    save_image_in(&image_dir(), id, width, height, bgra)
}

fn save_image_in(dir: &Path, id: u32, width: u32, height: u32, bgra: &[u8]) -> Option<PathBuf> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for &[b, g, r, a] in bgra.as_chunks::<4>().0 {
        let straight = |c: u8| if a == 0 { 0 } else { ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
        rgba.extend_from_slice(&[straight(r), straight(g), straight(b), a]);
    }
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).ok()?;
    let path = dir.join(format!("{id}.png"));
    match image::save_buffer(&path, &rgba, width, height, image::ExtendedColorType::Rgba8) {
        Ok(()) => {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            Some(path)
        }
        Err(err) => {
            tracing::debug!("notification picture not saved: {err}");
            None
        }
    }
}

/// Deletes the saved picture of a notification leaving the history (only ours).
pub fn remove_image(n: &Notification) {
    if let Some(NotifyImage::Path(path)) = &n.image
        && Path::new(path).parent() == Some(image_dir().as_path())
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Saved pictures no notification refers to any more go.
fn prune_images(list: &[Notification]) {
    let Ok(entries) = std::fs::read_dir(image_dir()) else { return };
    for entry in entries.flatten() {
        let path = entry.path().display().to_string();
        let used = list.iter().any(|n| matches!(&n.image, Some(NotifyImage::Path(p)) if *p == path));
        if !used {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_history_loses_actions_and_keeps_ids_apart() {
        let history = History {
            next_id: 3,
            dnd: true,
            unread: 9,
            list: vec![
                Notification { id: 7, actions: vec![("default".into(), "Open".into())], resident: true, ..Default::default() },
                Notification { id: 5, transient: true, ..Default::default() },
            ],
        };
        let restored = parse(&serde_json::to_string(&history).unwrap()).unwrap();
        assert_eq!(restored.list.len(), 1, "transient ones aren't kept");
        assert!(restored.list[0].actions.is_empty() && !restored.list[0].resident);
        assert_eq!(restored.next_id, 8, "past the highest id kept");
        assert_eq!(restored.unread, 1);
        assert!(restored.dnd);
    }

    #[test]
    fn pixels_become_straight_rgba() {
        let dir = std::env::temp_dir().join(format!("lebedia-history-test-{}", std::process::id()));
        let path = save_image_in(&dir, 1, 1, 1, &[0, 0, 128, 128]).unwrap();
        let image = image::open(&path).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 128], "half-transparent red, un-premultiplied");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
