//! The built-in lock screen: the dimmed wallpaper, a clock and a password field, checked with
//! PAM on a worker thread. External lockers (ext-session-lock) still work; this is what the
//! `lock` action and the idle timeout use.
//!
//! The password lives in a fixed-capacity buffer (so it never reallocates and leaves copies
//! behind) and is wiped when it's submitted or cleared, and after the check.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::time::Duration;

use pam_client::{ConversationHandler, ErrorCode, Flag};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::input::keyboard::Keysym;
use smithay::output::Output;
use smithay::reexports::calloop::channel;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::LoopHandle;
use smithay::utils::{Physical, Rectangle};
use zeroize::{Zeroize, Zeroizing};

use super::{UiBuffer, layout_size, rounded_rect, set_color, text_layout};
use crate::config::{Color, UiConfig};
use crate::render::OutputElements;
use crate::state::{Lebedia, LockState, State};
use crate::wm::output_geometry;

const MAX_PASSWORD: usize = 256;
const WARNING: Color = Color([0.92, 0.44, 0.57, 1.0]);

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
}

impl Locker {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> Locker {
        let (sender, receiver) = channel::channel::<bool>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(ok) = event {
                state.lebedia.lock_checked(ok);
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

impl Lebedia {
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
        let spawned = std::thread::Builder::new().name("lebedia-pam".into()).spawn(move || {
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
            tracing::info!("unlocking session (built-in)");
            self.lock = LockState::Unlocked;
            self.locker.status = LockStatus::Idle;
            self.locker.failures = 0;
            self.refresh_focus();
        } else {
            self.locker.status = LockStatus::Failed;
            self.locker.failures += 1;
        }
        self.queue_redraw_all();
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
        let card = (420.0f64.min(output_geo.size.w - 40.0), 250.0);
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
        };
        let ui = &self.config.ui;
        let accent = self.config.decoration.active_border;
        let key = super::key_of((
            geometry.size.w,
            geometry.size.h,
            scale.to_bits(),
            &content,
            accent.0.map(f32::to_bits),
            format!("{ui:?}"),
        ));
        let buffer = self.locker.buffers.entry(output.name()).or_default();
        buffer.update(renderer, key, geometry.size, |cr| draw(cr, scale, card, &content, ui, accent));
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
}

fn draw(cr: &cairo::Context, scale: f64, (w, h): (f64, f64), content: &LockContent, ui: &UiConfig, accent: Color) {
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
    y += centred(cr, &format!("{family} Bold {}", (base * 4.4).round()), &content.clock, y, ui.fg);
    y += centred(cr, &format!("{family} {}", (base * 1.1).round()), &content.date, y, ui.dim) + 22.0;

    // The password field: one dot per character, or the user name as a hint.
    let field_w = (w - 60.0).min(300.0);
    let field_h = 44.0;
    let fx = (w - field_w) / 2.0;
    rounded_rect(cr, fx, y, field_w, field_h, [field_h / 2.0; 4]);
    set_color(cr, Color([0.0, 0.0, 0.0, 0.35]));
    let _ = cr.fill_preserve();
    let outline = match content.status {
        LockStatus::Failed => WARNING,
        LockStatus::Checking => ui.dim,
        LockStatus::Idle => accent,
    };
    set_color(cr, outline);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
    if content.dots == 0 {
        let hint = format!("Password for {}", content.user);
        let layout = text_layout(cr, &ui.font, &hint, Some(field_w - 32.0));
        let (tw, th) = layout_size(&layout);
        cr.move_to(fx + (field_w - tw) / 2.0, y + (field_h - th) / 2.0);
        set_color(cr, ui.dim);
        pangocairo::functions::show_layout(cr, &layout);
    } else {
        let r = 4.0;
        let gap = 7.0;
        let max = ((field_w - 40.0) / (2.0 * r + gap)).floor().max(1.0) as usize;
        let n = content.dots.min(max);
        let total = n as f64 * (2.0 * r + gap) - gap;
        let mut x = fx + (field_w - total) / 2.0 + r;
        set_color(cr, ui.fg);
        for _ in 0..n {
            cr.arc(x, y + field_h / 2.0, r, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            x += 2.0 * r + gap;
        }
    }
    y += field_h + 12.0;

    let (status, color) = match (content.status, content.caps) {
        (LockStatus::Checking, _) => ("Checking…", ui.dim),
        (LockStatus::Failed, _) => ("Wrong password", WARNING),
        (_, true) => ("Caps Lock is on", accent),
        _ => ("", ui.dim),
    };
    if !status.is_empty() && y < h {
        centred(cr, &ui.font, status, y, color);
    }
}

impl Lebedia {
    /// Watches for inactivity: locks after `[lock] idle_timeout` and turns the monitors off after
    /// `dpms_timeout`. A single timer re-arms itself for whichever deadline is next; this restarts
    /// it right away, so changed timeouts apply at once.
    pub fn rearm_idle_timer(&mut self) {
        if let Some(token) = self.idle_timer.take() {
            self.loop_handle.remove(token);
        }
        let inserted = self
            .loop_handle
            .insert_source(Timer::immediate(), |_, _, state| TimeoutAction::ToDuration(state.idle_check()));
        match inserted {
            Ok(token) => self.idle_timer = Some(token),
            Err(err) => tracing::warn!("no idle timer: {err}"),
        }
    }
}

impl State {
    fn idle_check(&mut self) -> Duration {
        let lb = &mut self.lebedia;
        let config = &lb.config.lock;
        let idle = lb.last_activity.elapsed();
        let inhibited = !lb.idle_inhibitors.is_empty();
        let mut next = Duration::from_secs(60);
        let mut consider = |timeout: u64, active: bool| -> bool {
            if timeout == 0 || !active || inhibited {
                return false;
            }
            let timeout = Duration::from_secs(timeout);
            if idle >= timeout {
                return true;
            }
            next = next.min(timeout - idle);
            false
        };
        let lock_due = consider(config.idle_timeout, !lb.is_locked());
        let dpms_due = consider(config.dpms_timeout, lb.monitors_active);
        if lock_due {
            lb.lock_now();
        }
        if dpms_due {
            tracing::info!("idle: turning monitors off");
            lb.monitors_active = false;
            self.backend.set_monitors_active(false);
        }
        next.max(Duration::from_millis(500))
    }
}

