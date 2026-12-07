//! The built-in lock screen: the dimmed wallpaper, a clock and a password field, checked with
//! PAM on a worker thread. External lockers (ext-session-lock) still work; this is what the
//! `lock` action and the idle timeout use.
//!
//! While it shows and a screen is on, the fingerprint reader listens too (fprintd); the line
//! under the password field says so, and a match unlocks.
//!
//! The password lives in a fixed-capacity buffer (so it never reallocates and leaves copies
//! behind) and is wiped when it's submitted or cleared, and after the check.

use std::collections::HashMap;
use std::ffi::{CStr, CString};

use pam_client::{ConversationHandler, ErrorCode, Flag};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::input::keyboard::Keysym;
use smithay::output::Output;
use smithay::reexports::calloop::channel;
use smithay::reexports::calloop::LoopHandle;
use smithay::utils::{Physical, Rectangle};
use zeroize::{Zeroize, Zeroizing};

use super::{UiBuffer, layout_size, rounded_rect, set_color, text_layout};
use crate::config::{Color, UiConfig};
use crate::theme::Colors;
use crate::render::OutputElements;
use crate::state::{Oppas, LockState, State};
use crate::wm::output_geometry;

const MAX_PASSWORD: usize = 256;

/// What the fingerprint line under the password field says.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FingerprintHint {
    Listening,
    Retry(&'static str),
    NoMatch,
    /// Not listening any more, and why.
    Off(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum LockStatus {
    #[default]
    Idle,
    Checking,
    Failed,
}

pub struct Locker {
    password: Zeroizing<String>,
    pub status: LockStatus,
    pub failures: u32,
    user: String,
    results: Option<channel::Sender<bool>>,
    buffers: HashMap<String, UiBuffer>,
    dim_ids: HashMap<String, smithay::backend::renderer::element::Id>,
    /// The reader was asked to listen.
    fingerprint_on: bool,
    pub fingerprint: Option<FingerprintHint>,
}

impl Locker {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> Locker {
        let (sender, receiver) = channel::channel::<bool>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(ok) = event {
                state.oppas.lock_checked(ok);
            }
        });
        let ok = match inserted {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!("no lock screen: {err}");
                false
            }
        };
        Locker {
            password: Zeroizing::new(String::with_capacity(MAX_PASSWORD)),
            status: LockStatus::Idle,
            failures: 0,
            user: current_user(),
            results: ok.then_some(sender),
            buffers: HashMap::new(),
            dim_ids: HashMap::new(),
            fingerprint_on: false,
            fingerprint: None,
        }
    }

    fn clear(&mut self) {
        // Wipes the whole allocation in place; the capacity stays, so nothing reallocates.
        self.password.zeroize();
    }

    fn backspace(&mut self) {
        let Some(last) = self.password.chars().next_back() else { return };
        let len = self.password.len() - last.len_utf8();
        // SAFETY: zero bytes are valid UTF-8, and truncating at a char boundary keeps it so.
        let bytes = unsafe { self.password.as_mut_vec() };
        bytes[len..].zeroize();
        bytes.truncate(len);
    }
}

fn current_user() -> String {
    if let Ok(user) = std::env::var("USER")
        && !user.is_empty()
    {
        return user;
    }
    let uid = rustix::process::getuid().as_raw().to_string();
    std::fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|passwd| {
            passwd.lines().find_map(|line| {
                let mut fields = line.split(':');
                let name = fields.next()?;
                (fields.nth(1)? == uid).then(|| name.to_string())
            })
        })
        .unwrap_or_default()
}

/// Answers PAM's prompts with the user name and password, and wipes the password when done.
struct Conversation {
    user: String,
    password: Zeroizing<String>,
}

impl ConversationHandler for Conversation {
    fn prompt_echo_on(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        CString::new(self.user.clone()).map_err(|_| ErrorCode::CONV_ERR)
    }

    fn prompt_echo_off(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        CString::new(self.password.as_bytes()).map_err(|_| ErrorCode::CONV_ERR)
    }

    fn text_info(&mut self, msg: &CStr) {
        tracing::debug!("pam: {}", msg.to_string_lossy());
    }

    fn error_msg(&mut self, msg: &CStr) {
        tracing::info!("pam: {}", msg.to_string_lossy());
    }
}

/// What a key does on the lock screen (`ctrl` is any of Ctrl, Alt or Super held).
enum LockKey {
    Submit,
    Clear,
    Backspace,
    Char(char),
}

fn lock_key(sym: Keysym, ctrl: bool) -> Option<LockKey> {
    Some(match sym {
        Keysym::Return | Keysym::KP_Enter => LockKey::Submit,
        Keysym::Escape => LockKey::Clear,
        Keysym::BackSpace if ctrl => LockKey::Clear,
        Keysym::BackSpace => LockKey::Backspace,
        Keysym::u if ctrl => LockKey::Clear,
        _ if ctrl => return None,
        other => LockKey::Char(other.key_char().filter(|c| !c.is_control())?),
    })
}

impl Oppas {
    pub fn is_internally_locked(&self) -> bool {
        matches!(self.lock, LockState::Internal)
    }

    /// Locks the session with the built-in lock screen.
    pub fn lock_now(&mut self) {
        if self.is_locked() {
            return;
        }
        tracing::info!("locking session (built-in)");
        self.lock = LockState::Internal;
        self.locker.clear();
        self.locker.status = LockStatus::Idle;
        self.close_launcher();
        self.close_panel();
        self.refresh_focus();
        self.queue_redraw_all();
    }

    /// Handles a key press on the lock screen.
    pub fn lock_key(&mut self, sym: Keysym, ctrl: bool) {
        let Some(key) = lock_key(sym, ctrl) else { return };
        if self.locker.status == LockStatus::Checking {
            return;
        }
        match key {
            LockKey::Submit => self.lock_submit(),
            LockKey::Clear => self.locker.clear(),
            LockKey::Backspace => self.locker.backspace(),
            LockKey::Char(c) => {
                // Never grow past the reserved capacity, so the buffer is never copied.
                if self.locker.password.len() + c.len_utf8() <= MAX_PASSWORD {
                    self.locker.password.push(c);
                }
            }
        }
        if !matches!(key, LockKey::Submit) && self.locker.status == LockStatus::Failed {
            self.locker.status = LockStatus::Idle;
        }
        self.queue_redraw_all();
    }

    fn lock_submit(&mut self) {
        if self.locker.password.is_empty() {
            return;
        }
        let Some(results) = self.locker.results.clone() else { return };
        let mut password = Zeroizing::new(String::with_capacity(MAX_PASSWORD));
        password.push_str(&self.locker.password);
        self.locker.clear();
        self.locker.status = LockStatus::Checking;
        let user = self.locker.user.clone();
        let service = self.config.lock.pam_service.clone();
        let spawned = std::thread::Builder::new().name("oppas-pam".into()).spawn(move || {
            crate::priority::background();
            let conversation = Conversation { user: user.clone(), password };
            let ok = pam_client::Context::new(&service, Some(&user), conversation)
                .and_then(|mut context| context.authenticate(Flag::NONE))
                .inspect_err(|err| tracing::info!("authentication failed: {err}"))
                .is_ok();
            let _ = results.send(ok);
        });
        if spawned.is_err() {
            self.locker.status = LockStatus::Failed;
        }
    }

    fn lock_checked(&mut self, ok: bool) {
        if !self.is_internally_locked() {
            return;
        }
        if ok {
            self.unlock_internal("password");
        } else {
            self.locker.status = LockStatus::Failed;
            self.locker.failures += 1;
        }
        self.queue_redraw_all();
    }

    fn unlock_internal(&mut self, how: &str) {
        tracing::info!("unlocking session (built-in, {how})");
        self.lock = LockState::Unlocked;
        self.locker.status = LockStatus::Idle;
        self.locker.failures = 0;
        self.locker.clear();
        self.update_fingerprint();
        self.unlocked_by_user();
        self.refresh_focus();
        self.queue_redraw_all();
    }

    /// Lets the fingerprint reader listen while the built-in lock screen shows on a lit screen
    /// (cheap; called every loop).
    pub fn update_fingerprint(&mut self) {
        let want = self.config.lock.fingerprint
            && self.is_internally_locked()
            && self.services.mode == crate::services::ServicesMode::Dbus
            && self.outputs.iter().any(|o| self.output_lit(&o.output));
        if want == self.locker.fingerprint_on {
            return;
        }
        self.locker.fingerprint_on = want;
        if !want {
            self.locker.fingerprint = None;
        }
        let cmd = if want { crate::services::FingerprintCmd::Start } else { crate::services::FingerprintCmd::Stop };
        self.services.send(crate::services::ServiceCmd::Fingerprint(cmd));
        self.queue_redraw_all();
    }

    pub fn fingerprint_event(&mut self, event: crate::services::FingerprintEvent) {
        use crate::services::FingerprintEvent as E;
        let hint = match event {
            // Listening again after a miss: the miss stays said until the next scan.
            E::Listening if matches!(self.locker.fingerprint, Some(FingerprintHint::NoMatch | FingerprintHint::Retry(_))) => return,
            E::Listening => Some(FingerprintHint::Listening),
            E::Retry(message) => Some(FingerprintHint::Retry(message)),
            E::NoMatch => Some(FingerprintHint::NoMatch),
            E::Off(reason) => reason.map(FingerprintHint::Off),
            E::Matched => {
                // The reader stops by itself after a match.
                self.locker.fingerprint_on = false;
                self.locker.fingerprint = None;
                if self.is_internally_locked() {
                    self.unlock_internal("fingerprint");
                }
                return;
            }
        };
        if !self.locker.fingerprint_on {
            return;
        }
        self.locker.fingerprint = hint;
        if self.is_internally_locked() {
            self.queue_redraw_all();
        }
    }

    /// The lock screen of `output`, front to back: the card, a dim layer, the wallpaper.
    pub fn lock_screen_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        scale: f64,
        out: &mut Vec<OutputElements>,
    ) {
        let output_geo = output_geometry(output).to_f64();
        let card = (420.0f64.min(output_geo.size.w - 40.0), 250.0 + LOGO_WIDTH / super::logo::aspect() + LOGO_GAP);
        let local = Rectangle::new(
            ((output_geo.size.w - card.0) / 2.0, (output_geo.size.h - card.1) / 2.0 - output_geo.size.h * 0.06).into(),
            card.into(),
        );
        let geometry: Rectangle<i32, Physical> = local.to_physical_precise_round(scale);
        let now = chrono::Local::now();
        let caps = self.seat.get_keyboard().is_some_and(|k| k.modifier_state().caps_lock);
        let content = LockContent {
            clock: now.format(&self.config.menu.clock_format).to_string(),
            date: now.format("%A %d %B").to_string(),
            user: self.locker.user.clone(),
            dots: self.locker.password.chars().count(),
            status: self.locker.status,
            caps,
            fingerprint: self.locker.fingerprint.clone(),
        };
        let ui = &self.config.ui;
        let colors = &self.theme.colors;
        let key = super::key_of((
            geometry.size.w,
            geometry.size.h,
            scale.to_bits(),
            &content,
            self.theme.generation,
            super::style_key(ui),
        ));
        let buffer = self.locker.buffers.entry(output.name()).or_default();
        buffer.update(renderer, key, geometry.size, |cr| draw(cr, scale, card, &content, ui, colors));
        if let Some(element) = buffer.element(geometry.loc, 1.0) {
            out.push(OutputElements::Ui(element));
        }

        let size = output_geo.size.to_physical_precise_round(scale);
        let wallpaper = self.wallpaper_element(renderer, output, size);
        let id = self
            .locker
            .dim_ids
            .entry(output.name())
            .or_insert_with(smithay::backend::renderer::element::Id::new)
            .clone();
        let dim = if wallpaper.is_some() { [0.0, 0.0, 0.0, 0.55] } else { [0.0, 0.0, 0.0, 1.0] };
        out.push(OutputElements::Solid(SolidColorRenderElement::new(
            id,
            Rectangle::from_size(size),
            CommitCounter::default(),
            dim,
            Kind::Unspecified,
        )));
        if let Some(wallpaper) = wallpaper {
            out.push(OutputElements::Ui(wallpaper));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LockContent {
    clock: String,
    date: String,
    user: String,
    dots: usize,
    status: LockStatus,
    caps: bool,
    fingerprint: Option<FingerprintHint>,
}

/// How wide the logo above the clock is, and the room under it.
const LOGO_WIDTH: f64 = 110.0;
const LOGO_GAP: f64 = 14.0;

fn draw(cr: &cairo::Context, scale: f64, (w, h): (f64, f64), content: &LockContent, ui: &UiConfig, c: &Colors) {
    cr.scale(scale, scale);
    let font = pango::FontDescription::from_string(&ui.font);
    let base = f64::from(font.size()) / f64::from(pango::SCALE);
    let family = font.family().map(|f| f.to_string()).unwrap_or_else(|| "Sans".into());
    let centred = |cr: &cairo::Context, font: &str, text: &str, y: f64, color: Color| -> f64 {
        let layout = text_layout(cr, font, text, Some(w));
        let (tw, th) = layout_size(&layout);
        cr.move_to((w - tw) / 2.0, y);
        set_color(cr, color);
        pangocairo::functions::show_layout(cr, &layout);
        th
    };
    let mut y = 0.0;
    super::logo::draw(cr, (w - LOGO_WIDTH) / 2.0, y, LOGO_WIDTH, c.accent);
    y += LOGO_WIDTH / super::logo::aspect() + LOGO_GAP;
    y += centred(cr, &format!("{family} Bold {}", (base * 4.4).round()), &content.clock, y, c.fg);
    y += centred(cr, &format!("{family} {}", (base * 1.1).round()), &content.date, y, c.dim) + 22.0;

    // The password field: one dot per character, or the user name as a hint.
    let field_w = (w - 60.0).min(300.0);
    let field_h = 44.0;
    let fx = (w - field_w) / 2.0;
    rounded_rect(cr, fx, y, field_w, field_h, [field_h / 2.0; 4]);
    set_color(cr, Color([0.0, 0.0, 0.0, 0.35]));
    let _ = cr.fill_preserve();
    let outline = match content.status {
        LockStatus::Failed => c.warning,
        LockStatus::Checking => c.dim,
        LockStatus::Idle => c.accent,
    };
    set_color(cr, outline);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
    if content.dots == 0 {
        let hint = format!("Password for {}", content.user);
        let layout = text_layout(cr, &ui.font, &hint, Some(field_w - 32.0));
        let (tw, th) = layout_size(&layout);
        cr.move_to(fx + (field_w - tw) / 2.0, y + (field_h - th) / 2.0);
        set_color(cr, c.dim);
        pangocairo::functions::show_layout(cr, &layout);
    } else {
        let r = 4.0;
        let gap = 7.0;
        let max = ((field_w - 40.0) / (2.0 * r + gap)).floor().max(1.0) as usize;
        let n = content.dots.min(max);
        let total = n as f64 * (2.0 * r + gap) - gap;
        let mut x = fx + (field_w - total) / 2.0 + r;
        set_color(cr, c.fg);
        for _ in 0..n {
            cr.arc(x, y + field_h / 2.0, r, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            x += 2.0 * r + gap;
        }
    }
    y += field_h + 12.0;

    let (status, color) = match (content.status, content.caps) {
        (LockStatus::Checking, _) => ("Checking…", c.dim),
        (LockStatus::Failed, _) => ("Wrong password", c.warning),
        (_, true) => ("Caps Lock is on", c.accent),
        _ => ("", c.dim),
    };
    if !status.is_empty() && y < h {
        y += centred(cr, &ui.font, status, y, color) + 6.0;
    }

    // The fingerprint reader: listening, or what happened.
    let hint = content.fingerprint.as_ref().map(|hint| match hint {
        FingerprintHint::Listening => ("Touch the fingerprint sensor to unlock".to_string(), c.dim),
        FingerprintHint::Retry(message) => (message.to_string(), c.accent),
        FingerprintHint::NoMatch => ("Fingerprint not recognised; try again".to_string(), c.warning),
        FingerprintHint::Off(reason) => (reason.clone(), c.dim),
    });
    if let Some((text, color)) = hint
        && y < h
    {
        let icon = pango::FontDescription::from_string(&ui.icon_font);
        let glyph = text_layout(cr, &icon.to_string(), "\u{f0237}", None);
        let label = text_layout(cr, &ui.font, &text, Some(w - 60.0));
        let ((gw, gh), (tw, th)) = (layout_size(&glyph), layout_size(&label));
        let x = (w - (gw + 8.0 + tw)) / 2.0;
        set_color(cr, color);
        cr.move_to(x, y + (th - gh) / 2.0);
        pangocairo::functions::show_layout(cr, &glyph);
        cr.move_to(x + gw + 8.0, y);
        pangocairo::functions::show_layout(cr, &label);
    }
}


