//! The clipboard manager. Every copy is read whole (each type the app offers, through pipes in the
//! event loop) and kept with the app it came from; oppas then holds the clipboard itself, so a
//! copy outlives its app and every paste is a request to oppas, noted with the app pasting (the
//! focused one, when a paste key was just pressed or oppas pasted).
//!
//! Copies marked secret (`x-kde-passwordManagerHint`, as KeePassXC marks them) and copies from apps
//! in `[clipboard] ignore` are left alone: not kept, not held, so a password manager's own clearing
//! keeps working. The history is kept in ~/.local/state/oppas/clipboard.json, pictures beside it.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use smithay::output::Output;
use smithay::reexports::calloop::channel;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, request_data_device_client_selection, set_data_device_selection,
};

use crate::clipview::{self, Kind, Shown};
use crate::config::action::{ClipAction, ClipRef, PickCmd};
use crate::oppmenu::menubar::{ClipView, PeekView};
use crate::oppmenu::popups::{Height, surface};
use crate::services::state::age_label;
use crate::state::{Oppas, State};

/// Text types, best first; a kept copy's text is offered in all of them.
const TEXT: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
/// X11 targets that aren't data.
const NOT_DATA: [&str; 8] = ["TARGETS", "MULTIPLE", "TIMESTAMP", "SAVE_TARGETS", "DELETE", "INSERT_PROPERTY", "INSERT_SELECTION", "LENGTH"];
/// KeePassXC's mark on a password it copies.
const SECRET: &str = "x-kde-passwordManagerHint";
/// How long an app may take to hand a copy over.
const READ_TIMEOUT: Duration = Duration::from_secs(3);
/// How long after a paste key a read counts as that paste.
const PASTE_WINDOW: Duration = Duration::from_secs(2);
/// After the pointer leaves the card, the copies stay this much longer.
const HOVER_GRACE: Duration = Duration::from_millis(1500);
/// Terminals by their app id (lowercase), besides those whose .desktop file says so.
const TERMINALS: &[&str] = &[
    "alacritty",
    "kitty",
    "foot",
    "footclient",
    "org.wezfurlong.wezterm",
    "wezterm",
    "com.mitchellh.ghostty",
    "ghostty",
    "org.kde.konsole",
    "konsole",
    "org.gnome.terminal",
    "gnome-terminal-server",
    "org.gnome.console",
    "kgx",
    "org.gnome.ptyxis",
    "xterm",
    "urxvt",
    "st",
    "st-256color",
    "terminator",
    "com.gexperts.tilix",
    "xfce4-terminal",
    "com.raggesilver.blackbox",
    "contour",
    "rio",
    "dev.warp.warp",
    "io.elementary.terminal",
    "lxterminal",
    "qterminal",
];

/// Copies shown under the menubar after a copy: the latest.
pub const SHOWN: usize = 1;
/// Copies in view at once while choosing one with the keys (Mod+B); the list scrolls.
pub const PICK_ROWS: usize = 7;
/// The section under the menubar, logical pixels (shared with the drawing).
pub const HEADER_H: f64 = 24.0;
pub const ROW_H: f64 = 44.0;
pub const IMAGE_ROW_H: f64 = 56.0;
pub const GAP: f64 = 4.0;
pub const BOTTOM: f64 = 8.0;
/// The peek at the chosen copy (Mod+B): a line of it, its padding, a picture's height.
pub const PEEK_LINE_H: f64 = 15.0;
pub const PEEK_PAD: f64 = 8.0;
pub const PEEK_IMAGE_H: f64 = 140.0;
/// Previews of pictures are at most this big.
const THUMB: u32 = 128;

/// One copy's data, in each type the app offered: what pastes get.
#[derive(Debug, Default)]
pub struct Payload {
    pub id: u64,
    pub items: Vec<(String, Arc<[u8]>)>,
}

impl Payload {
    fn get(&self, mime: &str) -> Option<&Arc<[u8]>> {
        self.items.iter().find(|(m, _)| m == mime).map(|(_, data)| data)
    }

    fn mimes(&self) -> Vec<String> {
        self.items.iter().map(|(m, _)| m.clone()).collect()
    }
}

/// Where a copy was pasted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pasted {
    pub app: String,
    /// Unix seconds.
    pub at: i64,
}

/// A copy in the history.
#[derive(Debug, Clone)]
pub struct Clip {
    pub id: u64,
    pub payload: Arc<Payload>,
    pub text: Option<String>,
    /// It holds a picture.
    pub image: bool,
    /// The picture saved for after a restart (PNG).
    pub image_path: Option<PathBuf>,
    /// What it is, its summary and its peek (none for a picture or data without text).
    pub shown: Option<Shown>,
    /// The app it was copied from: its name, and its app id.
    pub source: Option<String>,
    pub source_id: Option<String>,
    pub pasted: Vec<Pasted>,
    /// Unix seconds.
    pub copied_at: i64,
    /// What it holds, to know the same copy again.
    key: u64,
}

impl Clip {
    fn new(payload: Arc<Payload>, source: Option<(String, String)>, copied_at: i64) -> Clip {
        let text = text_of(&payload.items);
        let image = payload.items.iter().any(|(m, _)| m.starts_with("image/"));
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        for (_, data) in payload.items.iter().filter(|(m, _)| m.starts_with("image/")) {
            data.hash(&mut hasher);
        }
        let (source_id, source) = source.unzip();
        // Read once: markup, JSON, links and secrets show as what they are.
        let html = payload.get("text/html").map(|data| String::from_utf8_lossy(data).into_owned());
        let shown = text.as_deref().or(html.as_deref()).map(|t| clipview::describe(t, 160));
        Clip {
            id: payload.id,
            payload,
            text,
            image,
            image_path: None,
            shown,
            source,
            source_id,
            pasted: Vec::new(),
            copied_at,
            key: hasher.finish(),
        }
    }

    /// The apps it was pasted into, latest last, each once.
    pub fn pasted_into(&self) -> Vec<&str> {
        let mut apps: Vec<&str> = Vec::new();
        for paste in &self.pasted {
            apps.retain(|a| *a != paste.app);
            apps.push(&paste.app);
        }
        apps
    }
}

/// The types worth reading from an offer: the data ones, and of pictures only the best (apps make
/// each picture format on demand, and one is enough).
pub fn wanted(mimes: &[String]) -> Vec<String> {
    let picture = mimes.iter().find(|m| *m == "image/png").or_else(|| mimes.iter().find(|m| m.starts_with("image/")));
    let mut wanted: Vec<String> = mimes
        .iter()
        .filter(|m| !m.starts_with("image/") && (m.contains('/') || TEXT.contains(&m.as_str())))
        .filter(|m| !NOT_DATA.contains(&m.as_str()) && *m != SECRET)
        .cloned()
        .collect();
    wanted.extend(picture.cloned());
    wanted.truncate(24);
    wanted
}

/// A copy's text, from the best text type it has.
pub fn text_of(items: &[(String, Arc<[u8]>)]) -> Option<String> {
    TEXT.iter()
        .find_map(|t| items.iter().find(|(m, _)| m == t))
        .map(|(_, data)| String::from_utf8_lossy(data).into_owned())
        .filter(|t| !t.is_empty())
}

pub use crate::clipview::one_line;

/// The history as saved.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    next_id: u64,
    list: Vec<SavedClip>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedClip {
    id: u64,
    text: Option<String>,
    html: Option<String>,
    uris: Option<String>,
    image: Option<PathBuf>,
    source: Option<String>,
    source_id: Option<String>,
    pasted: Vec<Pasted>,
    copied_at: i64,
}

impl SavedClip {
    /// What's kept of a copy: its text (and HTML, file list) and its picture.
    fn of(clip: &Clip) -> Option<SavedClip> {
        let text = |mime: &str| clip.payload.get(mime).map(|data| String::from_utf8_lossy(data).into_owned());
        let saved = SavedClip {
            id: clip.id,
            text: clip.text.clone(),
            html: text("text/html"),
            uris: text("text/uri-list"),
            image: clip.image_path.clone(),
            source: clip.source.clone(),
            source_id: clip.source_id.clone(),
            pasted: clip.pasted.clone(),
            copied_at: clip.copied_at,
        };
        (saved.text.is_some() || saved.uris.is_some() || saved.image.is_some()).then_some(saved)
    }

    /// The copy again, offering what was kept.
    fn restore(self, max: usize) -> Option<Clip> {
        let mut items: Vec<(String, Arc<[u8]>)> = Vec::new();
        if let Some(text) = &self.text {
            let data: Arc<[u8]> = Arc::from(text.as_bytes());
            items.extend(TEXT.iter().map(|t| (t.to_string(), data.clone())));
        }
        if let Some(html) = &self.html {
            items.push(("text/html".into(), Arc::from(html.as_bytes())));
        }
        if let Some(uris) = &self.uris {
            items.push(("text/uri-list".into(), Arc::from(uris.as_bytes())));
        }
        let picture = self.image.as_ref().and_then(|path| std::fs::read(path).ok()).filter(|data| data.len() <= max);
        if let Some(data) = picture {
            items.push(("image/png".into(), Arc::from(data)));
        }
        if items.is_empty() {
            return None;
        }
        let image_path = self.image.filter(|path| path.is_file());
        let mut clip = Clip::new(Arc::new(Payload { id: self.id, items }), None, self.copied_at);
        clip.source = self.source;
        clip.source_id = self.source_id;
        clip.pasted = self.pasted;
        clip.image_path = image_path;
        Some(clip)
    }
}

fn file() -> PathBuf {
    crate::paths::state_dir().join("clipboard.json")
}

fn image_dir() -> PathBuf {
    crate::paths::state_dir().join("clipboard")
}

/// Writes `data` to `path` whole and privately: a private file beside it first, then renamed.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut out = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    out.write_all(data)?;
    out.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// A picture's preview, made on a worker (with where the picture was saved).
pub struct Thumb {
    id: u64,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    saved: Option<PathBuf>,
}

/// Decodes a picture into a preview, and saves it as a PNG with `save`, off the event loop.
fn picture_worker(tx: channel::Sender<Thumb>, id: u64, mime: String, data: Arc<[u8]>, save: bool) {
    let spawned = std::thread::Builder::new().name("oppas-clip-picture".into()).spawn(move || {
        crate::priority::background();
        let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(&*data)).with_guessed_format() else { return };
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(512 << 20);
        reader.limits(limits);
        let Ok(picture) = reader.decode() else { return };
        let saved = save.then(|| {
            let path = image_dir().join(format!("{id}.png"));
            let png = if mime == "image/png" {
                Some(data.to_vec())
            } else {
                let mut out = std::io::Cursor::new(Vec::new());
                picture.write_to(&mut out, image::ImageFormat::Png).ok().map(|_| out.into_inner())
            };
            png.filter(|png| write_private(&path, png).is_ok()).map(|_| path)
        });
        let small = picture.thumbnail(THUMB, THUMB).to_rgba8();
        let (width, height) = small.dimensions();
        let mut bgra = Vec::with_capacity(small.len());
        for &image::Rgba([r, g, b, a]) in small.pixels() {
            let premultiply = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
            bgra.extend_from_slice(&[premultiply(b), premultiply(g), premultiply(r), a]);
        }
        let _ = tx.send(Thumb { id, width, height, bgra, saved: saved.flatten() });
    });
    if let Err(err) = spawned {
        tracing::warn!("clipboard: no thread for a picture: {err}");
    }
}

/// A copy being read from the app that made it.
struct Reading {
    generation: u64,
    source: Option<(String, String)>,
    /// Types still coming, with their pipes' event sources.
    reads: HashMap<String, RegistrationToken>,
    data: Vec<(String, Vec<u8>)>,
}

/// The clipboard manager's state.
#[derive(Default)]
pub struct Clipboard {
    /// Newest first.
    pub history: Vec<Clip>,
    /// The copy oppas holds as the clipboard now.
    pub current: Option<u64>,
    /// Pictures' previews, by copy.
    pub thumbs: HashMap<u64, cairo::ImageSurface>,
    reading: Option<Reading>,
    generation: u64,
    next_id: u64,
    paste_asked: Option<Instant>,
    /// The latest copies show under the menubar until then.
    shown_until: Option<Instant>,
    hovered: bool,
    visible: bool,
    /// The card showing them (it keeps the room while it shrinks away).
    output: Option<String>,
    height: Height,
    /// The history has the keyboard (Mod+B): which copy is chosen, and on which card.
    pub picker: Option<Picker>,
    timer: Option<(Instant, RegistrationToken)>,
    save_pending: bool,
    thumbs_tx: Option<channel::Sender<Thumb>>,
}

/// The history choosing state (Mod+B).
#[derive(Debug, Clone)]
pub struct Picker {
    /// Index into the history.
    pub selected: usize,
    pub output: String,
}

impl Clipboard {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> Clipboard {
        let (tx, rx) = channel::channel::<Thumb>();
        let inserted = loop_handle.insert_source(rx, |event, _, state| {
            if let channel::Event::Msg(thumb) = event {
                state.oppas.clipboard_thumb(thumb);
            }
        });
        if let Err(err) = &inserted {
            tracing::warn!("clipboard: no picture previews: {err}");
        }
        Clipboard { next_id: 1, thumbs_tx: inserted.is_ok().then_some(tx), ..Clipboard::default() }
    }
}

impl Oppas {
    /// The focused window's app: its id, and its name from its desktop file.
    pub fn focused_app(&mut self) -> Option<(String, String)> {
        let app_id = self.focused_window().and_then(|id| self.window(id)).map(|w| w.app_id.clone()).filter(|a| !a.is_empty())?;
        let name = self.app_name(&app_id);
        Some((app_id, name))
    }

    fn app_name(&mut self, app_id: &str) -> String {
        if self.launcher.index.apps.is_empty() {
            self.launcher.index.refresh();
        }
        self.launcher.index.find(app_id).map_or_else(|| app_id.to_string(), |app| app.name.clone())
    }

    /// Whether the app is a terminal (copy and paste are Ctrl+Shift+C/V there): listed in
    /// `[clipboard] terminals`, a known one, or a TerminalEmulator by its .desktop file.
    pub fn is_terminal(&mut self, app_id: &str) -> bool {
        let id = app_id.to_lowercase();
        if self.config.clipboard.terminals.iter().any(|t| t.to_lowercase() == id) || TERMINALS.contains(&id.as_str()) {
            return true;
        }
        if self.launcher.index.apps.is_empty() {
            self.launcher.index.refresh();
        }
        self.launcher.index.find(app_id).is_some_and(|app| app.categories.iter().any(|c| c == "TerminalEmulator"))
    }

    /// An app copied something (`mimes` are the types it offers): read it all, then hold it.
    pub fn clipboard_copied(&mut self, mimes: Vec<String>) {
        // The app holds the clipboard now, whatever comes of reading it.
        self.clipboard.current = None;
        self.cancel_clipboard_read();
        if !self.config.clipboard.history || self.is_locked() {
            return;
        }
        if mimes.iter().any(|m| m == SECRET) {
            tracing::debug!("clipboard: a secret was copied; left alone");
            return;
        }
        let source = self.focused_app();
        let ignore = &self.config.clipboard.ignore;
        if source.as_ref().is_some_and(|(id, name)| ignore.iter().any(|i| i.eq_ignore_ascii_case(id) || i.eq_ignore_ascii_case(name))) {
            return;
        }
        self.clipboard.generation += 1;
        let generation = self.clipboard.generation;
        // smithay puts the new selection in place only after telling us about it: it's read once
        // it is (unless another copy came meanwhile).
        self.loop_handle.insert_idle(move |state| state.oppas.clipboard_read_all(generation, &mimes, source));
    }

    fn clipboard_read_all(&mut self, generation: u64, mimes: &[String], source: Option<(String, String)>) {
        if self.clipboard.generation != generation {
            return;
        }
        let max = self.config.clipboard.max_size.max(1) << 20;
        let mut reads = HashMap::new();
        for mime in wanted(mimes) {
            if let Some(token) = self.read_selection(generation, &mime, max) {
                reads.insert(mime, token);
            }
        }
        if reads.is_empty() {
            return;
        }
        self.clipboard.reading = Some(Reading { generation, source, reads, data: Vec::new() });
        let _ = self.loop_handle.insert_source(Timer::from_duration(READ_TIMEOUT), move |_, _, state| {
            state.oppas.clipboard_read_timeout(generation);
            TimeoutAction::Drop
        });
    }

    /// An app cleared the clipboard.
    pub fn clipboard_cleared(&mut self) {
        self.clipboard.current = None;
        self.cancel_clipboard_read();
    }

    /// Asks the app for its copy as `mime`, read through a pipe as it comes.
    fn read_selection(&mut self, generation: u64, mime: &str, max: usize) -> Option<RegistrationToken> {
        let (read, write) = std::io::pipe().ok()?;
        // Only our end doesn't block: the app writes into the other at its pace.
        let flags = rustix::fs::fcntl_getfl(&read).ok()?;
        rustix::fs::fcntl_setfl(&read, flags | rustix::fs::OFlags::NONBLOCK).ok()?;
        request_data_device_client_selection(&self.seat, mime.to_string(), OwnedFd::from(write)).ok()?;
        let mime = mime.to_string();
        let mut data = Vec::new();
        let inserted = self.loop_handle.insert_source(Generic::new(read, Interest::READ, Mode::Level), move |_, read, state| {
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match (&**read).read(&mut chunk) {
                    Ok(0) => {
                        state.oppas.clipboard_read(generation, &mime, Some(std::mem::take(&mut data)));
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => {
                        data.extend_from_slice(&chunk[..n]);
                        if data.len() > max {
                            tracing::debug!("clipboard: {mime} is over the size limit; not kept");
                            state.oppas.clipboard_read(generation, &mime, None);
                            return Ok(PostAction::Remove);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                    Err(_) => {
                        state.oppas.clipboard_read(generation, &mime, None);
                        return Ok(PostAction::Remove);
                    }
                }
            }
        });
        inserted.ok()
    }

    fn clipboard_read(&mut self, generation: u64, mime: &str, data: Option<Vec<u8>>) {
        let Some(reading) = self.clipboard.reading.as_mut().filter(|r| r.generation == generation) else { return };
        reading.reads.remove(mime);
        if let Some(data) = data.filter(|d| !d.is_empty()) {
            reading.data.push((mime.to_string(), data));
        }
        if reading.reads.is_empty() {
            self.clipboard_keep();
        }
    }

    fn clipboard_read_timeout(&mut self, generation: u64) {
        let Some(reading) = self.clipboard.reading.as_mut().filter(|r| r.generation == generation) else { return };
        // What came in time is kept; the rest is given up.
        for (_, token) in reading.reads.drain() {
            self.loop_handle.remove(token);
        }
        self.clipboard_keep();
    }

    fn cancel_clipboard_read(&mut self) {
        if let Some(reading) = self.clipboard.reading.take() {
            for token in reading.reads.into_values() {
                self.loop_handle.remove(token);
            }
        }
    }

    /// A copy fully read: at the top of the history, and held as the clipboard.
    fn clipboard_keep(&mut self) {
        let Some(reading) = self.clipboard.reading.take() else { return };
        if reading.data.is_empty() {
            return;
        }
        let id = self.clipboard.next_id.max(1);
        self.clipboard.next_id = id + 1;
        let items = reading.data.into_iter().map(|(mime, data)| (mime, Arc::from(data))).collect();
        let payload = Arc::new(Payload { id, items });
        let mut clip = Clip::new(payload.clone(), reading.source, chrono::Local::now().timestamp());
        // The same thing copied again moves up, and keeps where it was pasted.
        if let Some(i) = self.clipboard.history.iter().position(|c| c.key == clip.key) {
            let old = self.clipboard.history.remove(i);
            clip.pasted = old.pasted.clone();
            self.forget_clip(&old);
        }
        if let Some((mime, data)) = payload.items.iter().find(|(m, _)| m.starts_with("image/"))
            && let Some(tx) = &self.clipboard.thumbs_tx
        {
            picture_worker(tx.clone(), id, mime.clone(), data.clone(), self.config.clipboard.persist);
        }
        self.clipboard.history.insert(0, clip);
        let keep = self.config.clipboard.keep.max(1);
        for gone in self.clipboard.history.split_off(keep.min(self.clipboard.history.len())) {
            self.forget_clip(&gone);
        }
        // Held: it stays after the app closes, and pastes come here.
        set_data_device_selection(&self.display_handle, &self.seat, payload.mimes(), payload);
        self.clipboard.current = Some(id);
        self.clipboard.shown_until = Some(Instant::now() + Duration::from_secs_f64(self.config.clipboard.show_seconds.clamp(0.0, 60.0)));
        self.clipboard_changed();
    }

    /// A copy's preview and saved file are gone with it.
    fn forget_clip(&mut self, clip: &Clip) {
        self.clipboard.thumbs.remove(&clip.id);
        if let Some(path) = &clip.image_path
            && path.parent() == Some(image_dir().as_path())
        {
            let _ = std::fs::remove_file(path);
        }
    }

    fn clipboard_thumb(&mut self, thumb: Thumb) {
        let Some(clip) = self.clipboard.history.iter_mut().find(|c| c.id == thumb.id) else {
            // Gone meanwhile.
            if let Some(path) = thumb.saved {
                let _ = std::fs::remove_file(path);
            }
            return;
        };
        if thumb.saved.is_some() {
            clip.image_path = thumb.saved;
        }
        if let Some(preview) = surface(thumb.width, thumb.height, thumb.bgra) {
            self.clipboard.thumbs.insert(thumb.id, preview);
        }
        self.clipboard_changed();
    }

    /// A paste asked for the clipboard oppas holds. The data goes out on a thread (it can be
    /// big, and the app reads at its pace); the app is noted if a paste was just asked for.
    pub fn clipboard_send(&mut self, mime: &str, fd: OwnedFd, payload: &Arc<Payload>) {
        tracing::debug!("clipboard: copy {} read as {mime}", payload.id);
        let Some(data) = payload.get(mime).cloned() else { return };
        let spawned = std::thread::Builder::new().name("oppas-paste".into()).spawn(move || {
            crate::priority::background();
            let _ = std::fs::File::from(fd).write_all(&data);
        });
        if let Err(err) = spawned {
            tracing::warn!("clipboard: no thread to paste with: {err}");
        }
        if !self.clipboard.paste_asked.is_some_and(|at| at.elapsed() < PASTE_WINDOW) {
            return;
        }
        let Some((_, app)) = self.focused_app() else { return };
        let now = chrono::Local::now().timestamp();
        let Some(clip) = self.clipboard.history.iter_mut().find(|c| c.id == payload.id) else { return };
        // A paste may ask for a type or two: it counts once.
        if clip.pasted.last().is_some_and(|p| p.app == app && now - p.at < 3) {
            return;
        }
        clip.pasted.push(Pasted { app, at: now });
        if clip.pasted.len() > 20 {
            clip.pasted.remove(0);
        }
        self.clipboard_changed();
    }

    /// A paste key was pressed, or oppas pastes: the next read is that paste.
    pub fn paste_asked(&mut self) {
        self.clipboard.paste_asked = Some(Instant::now());
    }

    fn clip_index(&self, clip: ClipRef) -> Option<usize> {
        let history = &self.clipboard.history;
        match clip {
            ClipRef::Nth(n) => (1..=history.len()).contains(&n).then(|| n - 1),
            ClipRef::Id(id) => history.iter().position(|c| c.id == id),
        }
    }

    /// `clipboard copy|paste|remove|clear`. Returns whether a copy is on the clipboard to paste.
    pub fn clip_action(&mut self, action: ClipAction) -> bool {
        match action {
            ClipAction::Copy(clip) | ClipAction::Paste(clip) => {
                let Some(i) = self.clip_index(clip) else { return false };
                let clip = self.clipboard.history.remove(i);
                let payload = clip.payload.clone();
                self.clipboard.history.insert(0, clip);
                set_data_device_selection(&self.display_handle, &self.seat, payload.mimes(), payload.clone());
                self.clipboard.current = Some(payload.id);
                self.clipboard_changed();
                true
            }
            ClipAction::Remove(clip) => {
                if let Some(i) = self.clip_index(clip) {
                    let clip = self.clipboard.history.remove(i);
                    self.forget_clip(&clip);
                    self.clipboard_changed();
                }
                false
            }
            ClipAction::Clear => {
                for clip in std::mem::take(&mut self.clipboard.history) {
                    self.forget_clip(&clip);
                }
                self.clipboard_changed();
                false
            }
            ClipAction::Pick(cmd) => self.pick_cmd(cmd),
        }
    }

    fn clipboard_changed(&mut self) {
        if self.config.clipboard.persist && !self.clipboard.save_pending {
            self.clipboard.save_pending = true;
            let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::from_secs(1)), |_, _, state| {
                state.oppas.save_clipboard();
                TimeoutAction::Drop
            });
        }
        self.refresh_menu();
        self.refresh_panel();
    }

    /// Writes the history to disk now, if it changed.
    pub fn save_clipboard(&mut self) {
        if !self.clipboard.save_pending {
            return;
        }
        self.clipboard.save_pending = false;
        let saved = Saved { next_id: self.clipboard.next_id, list: self.clipboard.history.iter().filter_map(SavedClip::of).collect() };
        let written = serde_json::to_vec(&saved).map_err(std::io::Error::from).and_then(|json| write_private(&file(), &json));
        if let Err(err) = written {
            tracing::warn!("clipboard history not saved: {err}");
        }
    }

    /// The saved history, at start; its newest copy is the clipboard again.
    pub fn restore_clipboard(&mut self) {
        if !self.config.clipboard.history || !self.config.clipboard.persist {
            return;
        }
        let saved: Saved = std::fs::read(file()).ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default();
        let max = self.config.clipboard.max_size.max(1) << 20;
        let top = saved.list.iter().map(|c| c.id).max().unwrap_or(0);
        self.clipboard.next_id = saved.next_id.max(top + 1).max(1);
        self.clipboard.history = saved.list.into_iter().filter_map(|c| c.restore(max)).collect();
        // Pictures nobody refers to any more go.
        if let Ok(entries) = std::fs::read_dir(image_dir()) {
            for entry in entries.flatten() {
                if !self.clipboard.history.iter().any(|c| c.image_path.as_deref() == Some(entry.path().as_path())) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        if let Some(tx) = &self.clipboard.thumbs_tx {
            for clip in &self.clipboard.history {
                if let Some(data) = clip.payload.get("image/png") {
                    picture_worker(tx.clone(), clip.id, "image/png".into(), data.clone(), false);
                }
            }
        }
        if let Some(newest) = self.clipboard.history.first() {
            let payload = newest.payload.clone();
            set_data_device_selection(&self.display_handle, &self.seat, payload.mimes(), payload.clone());
            self.clipboard.current = Some(payload.id);
        }
    }

    /// The history for `oppas msg clipboard`: what each copy is, and where it came from and went.
    pub fn clipboard_snapshot(&self) -> serde_json::Value {
        let list: Vec<serde_json::Value> = self
            .clipboard
            .history
            .iter()
            .map(|clip| {
                let secret = clip.shown.as_ref().filter(|s| s.kind == Kind::Secret);
                serde_json::json!({
                    "id": clip.id,
                    "text": secret.map(|s| s.summary.clone()).or_else(|| clip.text.as_deref().map(|t| one_line(t, 120))),
                    "kind": clip.shown.as_ref().and_then(|s| s.kind.label()),
                    "picture": clip.image,
                    "types": clip.payload.mimes(),
                    "from": clip.source,
                    "app_id": clip.source_id,
                    "pasted": clip.pasted,
                    "copied_at": clip.copied_at,
                    "current": self.clipboard.current == Some(clip.id),
                })
            })
            .collect();
        serde_json::json!({ "visible": self.clipboard.visible, "history": list })
    }

    /// The latest copy as drawn under the menubar, or the part of the history in view while one
    /// is chosen with the keys.
    pub fn clip_views(&self) -> Vec<ClipView> {
        let now = chrono::Local::now();
        let (start, count, selected) = match &self.clipboard.picker {
            Some(picker) => (window_start(picker.selected, PICK_ROWS), PICK_ROWS, Some(picker.selected)),
            None => (0, SHOWN, None),
        };
        self.clipboard
            .history
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
            .map(|(index, clip)| {
                let mut detail: Vec<String> = clip.shown.as_ref().and_then(|s| s.kind.label()).map(String::from).into_iter().collect();
                detail.push(clip.source.clone().unwrap_or_else(|| "Copied".into()));
                detail.push(age_label(clip.copied_at, now));
                if let Some(app) = clip.pasted_into().last() {
                    detail.push(format!("→ {app}"));
                }
                let picture = self.clipboard.thumbs.contains_key(&clip.id).then(|| format!("clip:{}", clip.id));
                let height = if picture.is_some() { IMAGE_ROW_H } else { ROW_H };
                ClipView {
                    id: clip.id,
                    text: clip.shown.as_ref().map(|s| s.summary.clone()).or_else(|| clip.image.then(|| "A picture".into())),
                    image: picture,
                    detail: detail.join(" · "),
                    current: self.clipboard.current == Some(clip.id),
                    selected: selected == Some(index),
                    height: height as u32,
                }
            })
            .collect()
    }

    fn clip_area(views: &[ClipView]) -> f64 {
        if views.is_empty() {
            return 0.0;
        }
        let rows: f64 = views.iter().map(|v| f64::from(v.height)).sum();
        HEADER_H + rows + GAP * (views.len() - 1) as f64 + BOTTOM
    }

    /// How far the latest copies reach below `output`'s menubar and pop-ups.
    pub fn clip_extension(&self, output: &Output) -> f64 {
        match &self.clipboard.output {
            Some(name) if *name == output.name() => self.clipboard.height.at(Instant::now()),
            _ => 0.0,
        }
    }

    pub fn clips_animating(&self, output: &Output) -> bool {
        self.clipboard.output.as_deref() == Some(&output.name()) && self.clipboard.height.running(Instant::now())
    }

    /// The latest copies for `output`'s card, while they show there.
    pub fn card_clips(&self, output: &Output) -> Vec<ClipView> {
        if !self.clipboard.visible || self.clipboard.output.as_deref() != Some(&output.name()) {
            return Vec::new();
        }
        self.clip_views()
    }

    /// Shows the latest copies for a moment after a copy (and while the pointer is on the card
    /// then), on the focused output's card, and sizes the card.
    pub fn plan_clips(&mut self) {
        let now = Instant::now();
        if self.clipboard.picker.is_some() && (self.clipboard.history.is_empty() || self.is_locked()) {
            self.clipboard.picker = None;
        }
        // The list can't be chosen from where the island doesn't show (a fullscreen window).
        let hidden = self.clipboard.picker.as_ref().is_some_and(|p| {
            !self.outputs.iter().any(|o| o.output.name() == p.output && self.menu_visible(&o.output))
        });
        if hidden {
            self.clipboard.picker = None;
        }
        let picking = self.clipboard.picker.as_ref().map(|p| p.output.clone());
        let output = match &picking {
            Some(name) => self.outputs.iter().map(|o| o.output.clone()).find(|o| o.name() == *name),
            None => self.popups_showing(),
        };
        let hovered = output.as_ref().is_some_and(|o| self.oppmenu.hover.as_ref().is_some_and(|h| h.output == o.name()));
        if self.clipboard.hovered && !hovered && self.clipboard.visible {
            self.clipboard.shown_until = Some(now + HOVER_GRACE);
        }
        self.clipboard.hovered = hovered;
        let shown = picking.is_some()
            || self.clipboard.shown_until.is_some_and(|until| until > now)
            || (hovered && self.clipboard.visible);
        let visible = output.is_some() && shown && !self.clipboard.history.is_empty();
        self.clipboard.visible = visible;
        let target = if visible { Self::clip_area(&self.clip_views()) + peek_height(self.pick_peek().as_ref()) } else { 0.0 };
        if let Some(output) = output.as_ref().filter(|_| visible) {
            if self.clipboard.output.as_deref() != Some(&output.name()) {
                self.clipboard.height = Height::default();
            }
            self.clipboard.output = Some(output.name());
        }
        let before = self.clipboard.height.to;
        self.clipboard.height.set(target, now, self.config.animations.enabled);
        let card = self.outputs.iter().map(|o| o.output.clone()).find(|o| Some(o.name()) == self.clipboard.output);
        if (before - target).abs() >= 0.5
            && let Some(output) = &card
        {
            self.queue_redraw(output);
        }
        self.schedule_clip_timer();
    }

    /// A look at the copy chosen with the keys: its picture, or its first lines formatted, when
    /// that shows more than its row (never for a secret).
    pub fn pick_peek(&self) -> Option<PeekView> {
        let picker = self.clipboard.picker.as_ref()?;
        let clip = self.clipboard.history.get(picker.selected)?;
        if self.clipboard.thumbs.contains_key(&clip.id) {
            return Some(PeekView { lines: Vec::new(), mono: false, image: Some(format!("clip:{}", clip.id)) });
        }
        let shown = clip.shown.as_ref().filter(|s| s.kind != Kind::Secret && s.peek.len() > 1)?;
        Some(PeekView { lines: shown.peek.clone(), mono: shown.mono, image: None })
    }

    /// The latest copy's strip on `output`'s card (its full height), while it shows there on
    /// its own: the rail makes room for it. Not the list chosen from (Mod+B), which shows over
    /// the rail.
    pub fn copy_strip(&self, output: &Output) -> f64 {
        let here = self.clipboard.output.as_deref() == Some(&output.name());
        if here && self.clipboard.visible && self.clipboard.picker.is_none() { self.clipboard.height.to } else { 0.0 }
    }

    /// `clipboard pick …` (Mod+B): the history under the menubar takes the keyboard; Up and Down
    /// choose, Enter puts the copy on the clipboard, Backspace takes it away, Escape closes.
    pub fn pick_cmd(&mut self, cmd: PickCmd) -> bool {
        let len = self.clipboard.history.len();
        let selected = self.clipboard.picker.as_ref().map(|p| p.selected.min(len.saturating_sub(1)));
        let chosen = selected.and_then(|i| self.clipboard.history.get(i)).map(|c| c.id);
        let mut paste = false;
        match cmd {
            PickCmd::Toggle if self.clipboard.picker.is_some() => self.close_picker(),
            PickCmd::Toggle => {
                let Some(output) = self.active_output() else { return false };
                if len == 0 || self.is_locked() {
                    return false;
                }
                self.close_launcher();
                if self.oppmenu.panel.is_open() {
                    self.close_panel();
                }
                self.close_notify_pick();
                self.clipboard.picker = Some(Picker { selected: 0, output: output.name() });
            }
            PickCmd::Close => self.close_picker(),
            PickCmd::Up | PickCmd::Down => {
                if let (Some(picker), Some(i)) = (self.clipboard.picker.as_mut(), selected) {
                    picker.selected = if cmd == PickCmd::Up { i.saturating_sub(1) } else { (i + 1).min(len.saturating_sub(1)) };
                }
            }
            PickCmd::Select | PickCmd::Paste => {
                let Some(id) = chosen else { return false };
                self.close_picker();
                let action = if cmd == PickCmd::Paste { ClipAction::Paste(ClipRef::Id(id)) } else { ClipAction::Copy(ClipRef::Id(id)) };
                paste = self.clip_action(action) && cmd == PickCmd::Paste;
            }
            PickCmd::Remove => {
                let Some(id) = chosen else { return false };
                self.close_picker();
                let was_current = self.clipboard.current == Some(id);
                self.clip_action(ClipAction::Remove(ClipRef::Id(id)));
                // Off the clipboard too: the next newest takes its place, or nothing does.
                if was_current {
                    if self.clipboard.history.is_empty() {
                        clear_data_device_selection(&self.display_handle, &self.seat);
                        self.clipboard.current = None;
                    } else {
                        self.clip_action(ClipAction::Copy(ClipRef::Nth(1)));
                    }
                }
            }
        }
        self.refresh_menu();
        paste
    }

    /// Closes both lists under the island (the clipboard's and the notifications'), as the
    /// launcher, the hub or an overlay opens.
    pub(crate) fn close_pickers(&mut self) {
        self.close_picker();
        self.close_notify_pick();
    }

    pub(crate) fn close_picker(&mut self) {
        if self.clipboard.picker.take().is_some() {
            // The latest copy was just in view: it doesn't come back for the rest of its minute.
            self.clipboard.shown_until = None;
        }
    }

    /// Looks again when the latest copies are due to go.
    fn schedule_clip_timer(&mut self) {
        let next = self.clipboard.shown_until.filter(|until| *until > Instant::now() && self.clipboard.visible);
        if self.clipboard.timer.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        if let Some((_, token)) = self.clipboard.timer.take() {
            self.loop_handle.remove(token);
        }
        let Some(next) = next else { return };
        let after = next.saturating_duration_since(Instant::now()) + Duration::from_millis(10);
        let inserted = self.loop_handle.insert_source(Timer::from_duration(after), |_, _, state| {
            state.oppas.clipboard.timer = None;
            state.oppas.refresh_menu();
            TimeoutAction::Drop
        });
        if let Ok(token) = inserted {
            self.clipboard.timer = Some((next, token));
        }
    }
}

/// How much room a peek takes under the copies.
pub fn peek_height(peek: Option<&PeekView>) -> f64 {
    match peek {
        None => 0.0,
        Some(p) if p.image.is_some() => GAP + PEEK_IMAGE_H + 2.0 * PEEK_PAD,
        Some(p) => GAP + p.lines.len() as f64 * PEEK_LINE_H + 2.0 * PEEK_PAD,
    }
}

/// The first row in view of a list showing `rows` while the one at `selected` is chosen: it
/// scrolls only once the choice goes past its last row (the clipboard and notification lists).
pub fn window_start(selected: usize, rows: usize) -> usize {
    (selected + 1).saturating_sub(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_copy_stays_in_view() {
        assert_eq!(window_start(0, PICK_ROWS), 0);
        assert_eq!(window_start(PICK_ROWS - 1, PICK_ROWS), 0);
        assert_eq!(window_start(PICK_ROWS, PICK_ROWS), 1);
        assert_eq!(window_start(20, PICK_ROWS), 21 - PICK_ROWS);
    }

    fn items(list: &[(&str, &str)]) -> Vec<(String, Arc<[u8]>)> {
        list.iter().map(|(m, d)| (m.to_string(), Arc::from(d.as_bytes()))).collect()
    }

    #[test]
    fn only_data_types_and_one_picture_are_read() {
        let offered: Vec<String> = ["TARGETS", "UTF8_STRING", "text/plain", "image/bmp", "image/png", "image/jpeg", "SAVE_TARGETS", "text/html", SECRET]
            .map(String::from)
            .to_vec();
        assert_eq!(wanted(&offered), ["UTF8_STRING", "text/plain", "text/html", "image/png"]);
        let offered: Vec<String> = ["image/jpeg", "image/bmp"].map(String::from).to_vec();
        assert_eq!(wanted(&offered), ["image/jpeg"], "the first picture when there's no PNG");
    }

    #[test]
    fn the_best_text_is_taken() {
        assert_eq!(text_of(&items(&[("STRING", "latin"), ("text/plain;charset=utf-8", "ütf")])).as_deref(), Some("ütf"));
        assert_eq!(text_of(&items(&[("text/html", "<b>x</b>")])), None);
        assert_eq!(one_line("  fn main() {\n    println!();\n}  ", 80), "fn main() { println!(); }");
        assert_eq!(one_line("abcdefghij", 4), "abcd…");
    }

    #[test]
    fn copies_round_trip_through_the_saved_history() {
        let payload = Arc::new(Payload { id: 9, items: items(&[("text/plain", "hello"), ("text/html", "<p>hello</p>")]) });
        let mut clip = Clip::new(payload, Some(("Alacritty".into(), "Alacritty".into())), 100);
        clip.pasted.push(Pasted { app: "Firefox".into(), at: 120 });
        let saved = SavedClip::of(&clip).unwrap();
        let restored = SavedClip::restore(serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap(), 1 << 20).unwrap();
        assert_eq!(restored.text.as_deref(), Some("hello"));
        assert_eq!(restored.source.as_deref(), Some("Alacritty"));
        assert_eq!(restored.pasted_into(), ["Firefox"]);
        assert!(restored.payload.get("UTF8_STRING").is_some(), "text in every text type");
        assert!(restored.payload.get("text/html").is_some());
        assert_eq!(restored.key, clip.key, "known as the same copy again");
    }

    #[test]
    fn pasted_apps_are_listed_once() {
        let mut clip = Clip::new(Arc::new(Payload::default()), None, 0);
        for app in ["Firefox", "Kate", "Firefox"] {
            clip.pasted.push(Pasted { app: app.into(), at: 0 });
        }
        assert_eq!(clip.pasted_into(), ["Kate", "Firefox"]);
    }
}
