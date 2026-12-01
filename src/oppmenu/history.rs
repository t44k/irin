//! Notifications on disk, in oppas's state directory (`~/.local/state/oppas`), readable only by
//! you:
//!
//! - `notifications.json`: the live ones (unread, or still on screen), do not disturb and the
//!   next id. Small, written whole a moment after each change.
//! - `notification-history.jsonl`: the read ones, one line each, only ever added to (while
//!   `[notifications] keep_history` is on) and read back from the end a page at a time. Kept
//!   until "Clear history".
//! - `notifications/<id>.png`: pictures that came as pixels, of live ones; a read one's moves to
//!   `notifications/history/<received>-<id>.png` with its record.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::services::state::{Notification, NotifyImage, NotifyRecord, ReadHow};

/// The live state's format: 2 since the history went to its own file.
const VERSION: u32 = 2;
/// How much of the history file is read at a time, going back.
const CHUNK: usize = 64 * 1024;

/// The live notifications as saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Live {
    pub version: u32,
    /// The next id to hand out, so new notifications never take restored ones' ids.
    pub next_id: u32,
    pub dnd: bool,
    /// Newest first.
    pub list: Vec<Notification>,
    /// Only in files of an older oppas: how many of `list` were unread.
    #[serde(skip_serializing)]
    pub unread: Option<usize>,
}

/// What's read back at start.
#[derive(Debug, Default)]
pub struct Loaded {
    pub live: Live,
    /// Read ones out of an older oppas's file, to add to the history.
    pub migrated: Vec<NotifyRecord>,
}

pub fn file() -> PathBuf {
    crate::paths::state_dir().join("notifications.json")
}

pub fn history_file() -> PathBuf {
    crate::paths::state_dir().join("notification-history.jsonl")
}

pub fn image_dir() -> PathBuf {
    crate::paths::state_dir().join("notifications")
}

fn history_image_dir() -> PathBuf {
    image_dir().join("history")
}

/// `text` as the live state. Restored notifications can't reach their apps any more (those went
/// with the session), so their actions go. An older oppas's file kept everything in one list:
/// its unread ones stay live, the rest become history.
pub fn parse(text: &str) -> serde_json::Result<Loaded> {
    let mut live: Live = serde_json::from_str(text)?;
    live.list.retain(|n| !n.transient);
    for n in &mut live.list {
        n.actions.clear();
        n.action_colors.clear();
        n.resident = false;
    }
    // Plugins' notifications have ids of their own, apart from the D-Bus ones counted here.
    let top = live.list.iter().map(|n| n.id).filter(|id| *id < super::plugin_notify::PLUGIN_IDS).max().unwrap_or(0);
    live.next_id = live.next_id.max(top.saturating_add(1)).max(1);
    let mut migrated = Vec::new();
    if live.version < VERSION {
        let unread = live.unread.unwrap_or(live.list.len()).min(live.list.len());
        migrated = live
            .list
            .split_off(unread)
            .iter()
            .map(|n| {
                let image = match &n.image {
                    Some(NotifyImage::Path(path)) => Some(path.clone()),
                    _ => None,
                };
                NotifyRecord::of(n, ReadHow::Migrated, n.received, image)
            })
            .collect();
    }
    live.version = VERSION;
    live.unread = None;
    Ok(Loaded { live, migrated })
}

/// The saved live state (empty when there's none, or it can't be read).
pub fn load() -> Loaded {
    match std::fs::read_to_string(file()) {
        Ok(text) => parse(&text).unwrap_or_else(|err| {
            tracing::warn!("saved notifications unreadable ({err}); starting afresh");
            Loaded::default()
        }),
        Err(_) => Loaded::default(),
    }
}

/// How long the history file is: where reading back starts.
pub fn history_len() -> u64 {
    std::fs::metadata(history_file()).map(|m| m.len()).unwrap_or(0)
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Writes the live state whole: to a private file beside it first, then renamed over it.
pub fn save(live: &Live) -> std::io::Result<()> {
    let path = file();
    let dir = path.parent().unwrap_or(Path::new("."));
    private_dir(dir)?;
    let tmp = dir.join(".notifications.json.tmp");
    let mut out = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    out.write_all(&serde_json::to_vec(&Live { version: VERSION, ..live.clone() })?)?;
    out.sync_all()?;
    std::fs::rename(&tmp, &path)
}

/// Adds records to the end of the history file, a line each.
pub fn append(records: &[NotifyRecord]) -> std::io::Result<()> {
    append_to(&history_file(), records)
}

fn append_to(path: &Path, records: &[NotifyRecord]) -> std::io::Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    private_dir(path.parent().unwrap_or(Path::new(".")))?;
    let mut text = Vec::new();
    for record in records {
        serde_json::to_writer(&mut text, record)?;
        text.push(b'\n');
    }
    let mut out = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
    out.write_all(&text)
}

/// Up to `max` records ending at byte `before` of the history file, newest first, and where
/// they start (the `before` of the next page back; 0 at the beginning).
pub fn read_before(before: u64, max: usize) -> std::io::Result<(Vec<NotifyRecord>, u64)> {
    let mut file = std::fs::File::open(history_file())?;
    read_before_in(&mut file, before, max, CHUNK)
}

/// `read_before` on any reader, `chunk` bytes at a time. Lines that don't parse (one cut short
/// by a crash, an empty one) are skipped.
fn read_before_in<R: Read + Seek>(reader: &mut R, before: u64, max: usize, chunk: usize) -> std::io::Result<(Vec<NotifyRecord>, u64)> {
    let mut out = Vec::new();
    // `buf` holds the file from `start` up to `cursor`, the beginning of the oldest line taken.
    let mut start = before;
    let mut cursor = before;
    let mut buf: Vec<u8> = Vec::new();
    while out.len() < max && cursor > 0 {
        let region = &buf[..(cursor - start) as usize];
        let body = region.strip_suffix(b"\n").unwrap_or(region);
        match body.iter().rposition(|&b| b == b'\n') {
            Some(i) => {
                if let Ok(record) = serde_json::from_slice(&body[i + 1..]) {
                    out.push(record);
                }
                cursor = start + i as u64 + 1;
            }
            None if start == 0 => {
                if let Ok(record) = serde_json::from_slice(body) {
                    out.push(record);
                }
                cursor = 0;
            }
            None => {
                let n = (chunk.max(1) as u64).min(start);
                let from = start - n;
                reader.seek(SeekFrom::Start(from))?;
                let mut more = vec![0; n as usize];
                reader.read_exact(&mut more)?;
                more.extend_from_slice(region);
                buf = more;
                start = from;
            }
        }
    }
    Ok((out, cursor))
}

/// Deletes the history: its file and the pictures kept with it.
pub fn clear() {
    let _ = std::fs::remove_file(history_file());
    let _ = std::fs::remove_dir_all(history_image_dir());
}

/// A picture that came as pixels (premultiplied B, G, R, A), as a PNG beside the live state.
pub fn save_image(id: u32, width: u32, height: u32, bgra: &[u8]) -> Option<PathBuf> {
    save_image_in(&image_dir(), id, width, height, bgra)
}

fn save_image_in(dir: &Path, id: u32, width: u32, height: u32, bgra: &[u8]) -> Option<PathBuf> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for &[b, g, r, a] in bgra.as_chunks::<4>().0 {
        let straight = |c: u8| if a == 0 { 0 } else { ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
        rgba.extend_from_slice(&[straight(r), straight(g), straight(b), a]);
    }
    private_dir(dir).ok()?;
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

/// Our saved picture of a live notification, if it has one.
fn own_image(n: &Notification) -> Option<&Path> {
    match &n.image {
        Some(NotifyImage::Path(path)) if Path::new(path).parent() == Some(image_dir().as_path()) => Some(Path::new(path)),
        _ => None,
    }
}

/// Deletes the saved picture of a notification leaving for good (only ours).
pub fn remove_image(n: &Notification) {
    if let Some(path) = own_image(n) {
        let _ = std::fs::remove_file(path);
    }
}

/// The picture a read notification keeps in the history: ours moves along with it (named by
/// when it came, so ids starting over can't clash); another program's file is pointed at.
pub fn keep_image(n: &Notification) -> Option<String> {
    keep_image_in(n, &history_image_dir())
}

fn keep_image_in(n: &Notification, dir: &Path) -> Option<String> {
    if let Some(path) = own_image(n) {
        let kept = dir.join(format!("{}-{}.png", n.received, n.id));
        return (private_dir(dir).is_ok() && std::fs::rename(path, &kept).is_ok()).then(|| kept.display().to_string());
    }
    match &n.image {
        Some(NotifyImage::Path(path)) => Some(path.clone()),
        _ => None,
    }
}

/// Moves the pictures of records migrated from an older oppas's file into the history's own
/// directory (they used to sit with the live ones'), pointing the records at them.
pub fn migrate_images(records: &mut [NotifyRecord]) {
    let live = image_dir();
    for record in records {
        let Some(path) = record.image.clone() else { continue };
        if Path::new(&path).parent() != Some(live.as_path()) {
            continue;
        }
        let kept = history_image_dir().join(format!("{}-{}.png", record.received, record.id));
        record.image = (private_dir(&history_image_dir()).is_ok() && std::fs::rename(&path, &kept).is_ok()).then(|| kept.display().to_string());
    }
}

/// Saved pictures of live notifications that none refers to any more go (the history's own
/// directory is left alone).
pub fn prune_images(list: &[Notification]) {
    let Ok(entries) = std::fs::read_dir(image_dir()) else { return };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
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
    use std::io::Cursor;

    fn record(id: u32, summary: &str) -> NotifyRecord {
        NotifyRecord { id, summary: summary.into(), received: i64::from(id), ..Default::default() }
    }

    fn file_of(records: &[NotifyRecord]) -> Vec<u8> {
        let mut text = Vec::new();
        for r in records {
            serde_json::to_writer(&mut text, r).unwrap();
            text.push(b'\n');
        }
        text
    }

    fn ids(records: &[NotifyRecord]) -> Vec<u32> {
        records.iter().map(|r| r.id).collect()
    }

    #[test]
    fn pages_come_newest_first_from_the_end() {
        let text = file_of(&(1..=7).map(|i| record(i, "x")).collect::<Vec<_>>());
        let len = text.len() as u64;
        let mut reader = Cursor::new(text);
        let (page, next) = read_before_in(&mut reader, len, 3, 16).unwrap();
        assert_eq!(ids(&page), [7, 6, 5]);
        let (page, next) = read_before_in(&mut reader, next, 3, 16).unwrap();
        assert_eq!(ids(&page), [4, 3, 2]);
        let (page, next) = read_before_in(&mut reader, next, 3, 16).unwrap();
        assert_eq!((ids(&page), next), (vec![1], 0), "the first line, and the beginning");
        assert_eq!(read_before_in(&mut reader, 0, 3, 16).unwrap().0, vec![], "nothing before the beginning");
    }

    #[test]
    fn broken_and_partial_lines_are_skipped() {
        let mut text = file_of(&[record(1, "a")]);
        text.extend_from_slice(b"not json\n\n");
        text.extend_from_slice(&file_of(&[record(2, "b")]));
        text.extend_from_slice(b"{\"id\":3,\"summ");
        let len = text.len() as u64;
        let (page, next) = read_before_in(&mut Cursor::new(text), len, 10, 7).unwrap();
        assert_eq!((ids(&page), next), (vec![2, 1], 0));
    }

    #[test]
    fn lines_longer_than_a_chunk_are_read_whole() {
        let long = "word ".repeat(400);
        let text = file_of(&[record(1, &long), record(2, &long)]);
        let len = text.len() as u64;
        let (page, _) = read_before_in(&mut Cursor::new(text), len, 5, 64).unwrap();
        assert_eq!(ids(&page), [2, 1]);
        assert_eq!(page[0].summary, long);
    }

    #[test]
    fn old_files_migrate() {
        let old = serde_json::json!({
            "next_id": 3,
            "dnd": true,
            "unread": 1,
            "list": [
                { "id": 9, "summary": "new", "actions": [["default", "Open"]], "resident": true },
                { "id": 7, "summary": "transient", "transient": true },
                { "id": 5, "summary": "seen", "received": 50, "image": { "path": "/x.png" } },
            ],
        });
        let loaded = parse(&old.to_string()).unwrap();
        assert_eq!(ids_of(&loaded.live.list), [9], "the unread one stays live");
        assert!(loaded.live.list[0].actions.is_empty() && !loaded.live.list[0].resident);
        assert_eq!(ids(&loaded.migrated), [5], "transient ones aren't kept");
        assert_eq!((loaded.migrated[0].how, loaded.migrated[0].read_at), (ReadHow::Migrated, 50));
        assert_eq!(loaded.migrated[0].image.as_deref(), Some("/x.png"));
        assert_eq!((loaded.live.next_id, loaded.live.dnd, loaded.live.version), (10, true, VERSION));
    }

    fn ids_of(list: &[Notification]) -> Vec<u32> {
        list.iter().map(|n| n.id).collect()
    }

    #[test]
    fn live_state_round_trips() {
        let live = Live { version: VERSION, next_id: 12, dnd: false, list: vec![Notification { id: 11, ..Default::default() }], unread: None };
        let text = serde_json::to_string(&live).unwrap();
        assert!(!text.contains("unread"), "the old field isn't written");
        let loaded = parse(&text).unwrap();
        assert_eq!(loaded.live, live);
        assert!(loaded.migrated.is_empty(), "a current file migrates nothing");
    }

    #[test]
    fn records_are_appended_a_line_each() {
        let dir = std::env::temp_dir().join(format!("oppas-history-append-{}", std::process::id()));
        let path = dir.join("h.jsonl");
        append_to(&path, &[record(1, "a")]).unwrap();
        append_to(&path, &[record(2, "b"), record(3, "c")]).unwrap();
        let text = std::fs::read(&path).unwrap();
        let len = text.len() as u64;
        assert_eq!(ids(&read_before_in(&mut Cursor::new(text), len, 10, CHUNK).unwrap().0), [3, 2, 1]);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pixels_become_straight_rgba() {
        let dir = std::env::temp_dir().join(format!("oppas-history-test-{}", std::process::id()));
        let path = save_image_in(&dir, 1, 1, 1, &[0, 0, 128, 128]).unwrap();
        let image = image::open(&path).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 128], "half-transparent red, un-premultiplied");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn other_programs_pictures_are_pointed_at() {
        let n = Notification { image: Some(NotifyImage::Path("/usr/share/pixmaps/x.png".into())), ..Default::default() };
        assert_eq!(keep_image_in(&n, Path::new("/nonexistent")).as_deref(), Some("/usr/share/pixmaps/x.png"));
        assert_eq!(keep_image_in(&Notification::default(), Path::new("/nonexistent")), None);
    }
}
