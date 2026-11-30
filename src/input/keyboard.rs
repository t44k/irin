use std::time::Duration;

use smithay::backend::input::{Event, InputBackend, InputTime, KeyState, KeyboardKeyEvent};
use smithay::input::keyboard::{FilterResult, Keycode, Keysym, KeysymHandle, ModifiersState, XkbConfig};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat;

use super::KeyRepeat;
use crate::config::Action;
use crate::config::action::{ClipAction, PickCmd, Shortcut};
use crate::config::keys::Mods;
use crate::lebmenu::panel::{MenuCmd, PanelKey};
use crate::state::{Lebedia, State};
use crate::ui::launcher::{LauncherCmd, LauncherKey};

pub enum KeyAction {
    Bind { action: Action, repeat: bool },
    ChangeVt(i32),
}

impl State {
    pub(super) fn on_keyboard<B: InputBackend>(&mut self, event: B::KeyboardKeyEvent) {
        let keycode = event.key_code();
        let key_state = event.state();
        let time = event.time();
        self.restore_physical_keymap();

        if self.lebedia.key_repeat.as_ref().is_some_and(|r| key_state == KeyState::Released && r.keycode == keycode)
            || key_state == KeyState::Pressed
        {
            self.cancel_key_repeat();
        }

        let Some(keyboard) = self.lebedia.seat.get_keyboard() else { return };
        let serial = SERIAL_COUNTER.next_serial();
        let result = keyboard.input(self, keycode, key_state, serial, time, |state, mods, handle| {
            state.lebedia.filter_key(keycode, key_state, mods, &handle)
        });
        // Holding the `place` binds' modifiers shows where the next window opens.
        let mods = crate::config::keys::Mods::from_state(&keyboard.modifier_state());
        let allowed = !self.lebedia.is_locked() && !self.lebedia.shortcuts_inhibited();
        self.lebedia.placing_mods(mods, allowed);
        match result {
            Some(Some(KeyAction::Bind { action, repeat })) => {
                if repeat {
                    self.start_key_repeat(keycode, action.clone());
                }
                self.do_action(action, time);
            }
            Some(Some(KeyAction::ChangeVt(vt))) => self.backend.change_vt(vt),
            _ => (),
        }
    }

    /// A virtual keyboard may have swapped the seat keymap; physical keys bring ours back.
    fn restore_physical_keymap(&mut self) {
        if !self.lebedia.virtual_keymap_active {
            return;
        }
        self.lebedia.virtual_keymap_active = false;
        let Some(keyboard) = self.lebedia.seat.get_keyboard() else { return };
        let kb = self.lebedia.config.input.keyboard.clone();
        let config = XkbConfig {
            rules: &kb.rules,
            model: &kb.model,
            layout: &kb.layout,
            variant: &kb.variant,
            options: (!kb.options.is_empty()).then(|| kb.options.clone()),
        };
        if let Err(err) = keyboard.set_xkb_config(self, config) {
            tracing::warn!("failed to restore keymap: {err:?}");
        }
    }

    fn start_key_repeat(&mut self, keycode: Keycode, action: Action) {
        let kb = &self.lebedia.config.input.keyboard;
        let delay = Duration::from_millis(kb.repeat_delay.max(1) as u64);
        let interval = Duration::from_secs_f64(1.0 / f64::from(kb.repeat_rate.max(1)));
        let token = self
            .lebedia
            .loop_handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                state.do_action(action.clone(), InputTime::now());
                TimeoutAction::ToDuration(interval)
            })
            .expect("inserting a timer");
        self.lebedia.key_repeat = Some(KeyRepeat { keycode, token });
    }

    fn cancel_key_repeat(&mut self) {
        if let Some(repeat) = self.lebedia.key_repeat.take() {
            self.lebedia.loop_handle.remove(repeat.token);
        }
    }

    /// Copy, cut or paste in the focused app, the way it takes them: Ctrl+C/X/V, or in a terminal
    /// Ctrl+Shift+C/V (a terminal can't cut, so cut copies there).
    pub fn send_clipboard_key(&mut self, shortcut: Shortcut, time: InputTime) {
        let lb = &mut self.lebedia;
        let app = lb.focused_window().and_then(|id| lb.window(id)).map(|w| w.app_id.clone());
        let terminal = app.is_some_and(|app| lb.is_terminal(&app));
        let sym = match (shortcut, terminal) {
            (Shortcut::Copy, _) | (Shortcut::Cut, true) => Keysym::c,
            (Shortcut::Cut, false) => Keysym::x,
            (Shortcut::Paste, _) => {
                lb.paste_asked();
                Keysym::v
            }
        };
        self.send_shortcut(sym, terminal, time);
    }

    /// Sends Ctrl+`sym` (Ctrl+Shift+`sym` with `shift`) to the focused client as a full key tap,
    /// whatever modifiers are physically held. The release goes out right away with the real
    /// modifiers restored, so nothing is left looking pressed to the client.
    pub fn send_shortcut(&mut self, sym: Keysym, shift: bool, time: InputTime) {
        let Some(keyboard) = self.lebedia.seat.get_keyboard() else { return };
        let keycode = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            let layout = xkb.active_layout();
            (8..256u32)
                .map(Keycode::new)
                .find(|&code| xkb.raw_syms_for_key_in_layout(code, layout).contains(&sym))
        });
        let Some(keycode) = keycode else {
            tracing::warn!("no key produces {sym:?} in the current keymap");
            return;
        };
        let real = keyboard.modifier_state();
        let mut fake = real;
        fake.ctrl = true;
        fake.shift = shift;
        fake.alt = false;
        fake.logo = false;
        keyboard.set_modifier_state(fake);
        // Announced before the key: smithay sends a key's modifiers after the key, which suits real
        // typing (they went out when the modifier keys went down) but made this a bare key.
        keyboard.advertise_modifier_state(self);
        keyboard.input_forward(self, keycode, KeyState::Pressed, SERIAL_COUNTER.next_serial(), time, false);
        keyboard.set_modifier_state(real);
        keyboard.input_forward(self, keycode, KeyState::Released, SERIAL_COUNTER.next_serial(), time, true);
    }
}

impl Lebedia {
    fn filter_key(
        &mut self,
        keycode: Keycode,
        key_state: KeyState,
        mods: &ModifiersState,
        handle: &KeysymHandle<'_>,
    ) -> FilterResult<Option<KeyAction>> {
        if key_state == KeyState::Released {
            if self.suppressed_keys.remove(&keycode) {
                return FilterResult::Intercept(None);
            }
            return FilterResult::Forward;
        }

        let modified = handle.modified_sym().raw();
        if (Keysym::XF86_Switch_VT_1.raw()..=Keysym::XF86_Switch_VT_12.raw()).contains(&modified) {
            self.suppressed_keys.insert(keycode);
            let vt = (modified - Keysym::XF86_Switch_VT_1.raw() + 1) as i32;
            return FilterResult::Intercept(Some(KeyAction::ChangeVt(vt)));
        }

        // A layer surface picking something over everything (slurp) gets the keys the
        // launcher, hub and lists below would take.
        let grab = self.overlay_grab();
        let modal = !grab
            && !self.is_locked()
            && (self.launcher.output.is_some()
                || self.tray_menu_open()
                || self.clipboard.picker.is_some()
                || self.lebmenu.panel.is_open());
        // Screenshot and media keys (Print, the XF86 ones) reach their binds past those, so a
        // shot can show them.
        if modal
            && !self.shortcuts_inhibited()
            && let Some(sym) = handle.raw_latin_sym_or_raw_current_sym()
            && passes_modals(sym)
            && let Some(bind) = self.config.compiled.binds.iter().find(|b| b.combo.mods == Mods::from_state(mods) && b.combo.key == sym)
        {
            let (action, repeat) = (bind.action.clone(), bind.repeat);
            self.suppressed_keys.insert(keycode);
            return FilterResult::Intercept(Some(KeyAction::Bind { action, repeat }));
        }

        // An open launcher takes the keyboard; Mod combos still reach the binds.
        if self.launcher.output.is_some() && !self.is_locked() && !mods.logo && !grab {
            self.suppressed_keys.insert(keycode);
            let key = launcher_key(handle.modified_sym(), mods.ctrl || mods.alt);
            return FilterResult::Intercept(key.map(|key| KeyAction::Bind {
                action: Action::Launcher(LauncherCmd::Key(key)),
                repeat: key.repeats(),
            }));
        }

        // A tray icon's menu has the keyboard while it's open.
        if self.tray_menu_open() && !self.is_locked() && !mods.logo && !grab {
            self.suppressed_keys.insert(keycode);
            self.tray_menu_key(handle.modified_sym());
            return FilterResult::Intercept(None);
        }

        // The clipboard list under the menubar (Mod+B) has the keyboard while it shows.
        if self.clipboard.picker.is_some() && !self.is_locked() && !mods.logo && !grab {
            self.suppressed_keys.insert(keycode);
            let cmd = match handle.modified_sym() {
                Keysym::Up | Keysym::KP_Up => Some(PickCmd::Up),
                Keysym::Down | Keysym::KP_Down => Some(PickCmd::Down),
                Keysym::Return | Keysym::KP_Enter if mods.shift => Some(PickCmd::Select),
                Keysym::Return | Keysym::KP_Enter => Some(PickCmd::Paste),
                Keysym::BackSpace | Keysym::Delete => Some(PickCmd::Remove),
                Keysym::Escape => Some(PickCmd::Close),
                _ => None,
            };
            return FilterResult::Intercept(cmd.map(|cmd| KeyAction::Bind {
                action: Action::Clipboard(ClipAction::Pick(cmd)),
                repeat: matches!(cmd, PickCmd::Up | PickCmd::Down),
            }));
        }

        // So does an open control center. Text typed into one of its fields goes straight in,
        // never through an action (actions are logged).
        if self.lebmenu.panel.is_open() && !self.is_locked() && !mods.logo && !grab {
            self.suppressed_keys.insert(keycode);
            let sym = handle.modified_sym();
            let ctrl = mods.ctrl || mods.alt;
            if self.lebmenu.panel.has_focus()
                && !ctrl
                && let Some(ch) = sym.key_char().filter(|c| !c.is_control())
            {
                self.panel_type(&ch.to_string());
                return FilterResult::Intercept(None);
            }
            let key = panel_key(sym, ctrl);
            return FilterResult::Intercept(key.map(|key| KeyAction::Bind {
                action: Action::Menu(MenuCmd::Key(key)),
                repeat: key.repeats(),
            }));
        }

        let Some(sym) = handle.raw_latin_sym_or_raw_current_sym() else {
            return FilterResult::Forward;
        };
        let held = mods.ctrl || mods.alt || mods.logo;
        // Ctrl+V, Ctrl+Shift+V or Shift+Insert typed into an app: the clipboard read that follows
        // is a paste into it.
        let pasting = (mods.ctrl && sym == Keysym::v) || (mods.shift && !mods.ctrl && sym == Keysym::Insert);
        let mods = Mods::from_state(mods);
        let locked = self.is_locked();
        let inhibited = !locked && self.shortcuts_inhibited();
        for bind in &self.config.compiled.binds {
            if bind.combo.mods != mods || bind.combo.key != sym {
                continue;
            }
            if (locked && !bind.locked) || inhibited {
                break;
            }
            self.suppressed_keys.insert(keycode);
            return FilterResult::Intercept(Some(KeyAction::Bind {
                action: bind.action.clone(),
                repeat: bind.repeat,
            }));
        }
        // Everything else typed on the built-in lock screen goes to its password field.
        if self.is_internally_locked() {
            self.suppressed_keys.insert(keycode);
            self.lock_key(handle.modified_sym(), held);
            return FilterResult::Intercept(None);
        }
        if pasting {
            self.paste_asked();
        }
        FilterResult::Forward
    }

    /// Whether the focused surface asked to receive compositor shortcuts itself (VMs, remote
    /// desktops).
    fn shortcuts_inhibited(&self) -> bool {
        let Some(keyboard) = self.seat.get_keyboard() else { return false };
        let Some(surface) = keyboard.current_focus() else { return false };
        self.seat
            .keyboard_shortcuts_inhibitor_for_surface(&surface)
            .is_some_and(|inhibitor| inhibitor.is_active())
    }
}

/// What a key does in the control center (`ctrl` is Ctrl or Alt held).
/// Keys that reach their binds even while the launcher, hub or a list has the keyboard.
fn passes_modals(sym: Keysym) -> bool {
    matches!(sym, Keysym::Print | Keysym::Sys_Req) || (0x1008_0000..=0x1008_ffff).contains(&sym.raw())
}

fn panel_key(sym: Keysym, ctrl: bool) -> Option<PanelKey> {
    use PanelKey as K;
    Some(match sym {
        Keysym::Escape => K::Escape,
        Keysym::Return | Keysym::KP_Enter => K::Enter,
        Keysym::space => K::Space,
        Keysym::BackSpace if ctrl => K::DeleteWord,
        Keysym::BackSpace => K::Backspace,
        Keysym::w if ctrl => K::DeleteWord,
        Keysym::u if ctrl => K::Clear,
        Keysym::Up | Keysym::KP_Up => K::Up,
        Keysym::Down | Keysym::KP_Down => K::Down,
        Keysym::Left | Keysym::KP_Left => K::Left,
        Keysym::Right | Keysym::KP_Right => K::Right,
        Keysym::Tab => K::Tab,
        Keysym::ISO_Left_Tab => K::BackTab,
        _ if ctrl => return None,
        other => K::Digit(other.key_char().and_then(|c| c.to_digit(10)).filter(|d| *d > 0)? as u8),
    })
}

/// What a key does in the launcher (`ctrl` is Ctrl or Alt held).
fn launcher_key(sym: Keysym, ctrl: bool) -> Option<LauncherKey> {
    use LauncherKey as K;
    Some(match sym {
        Keysym::Escape => K::Close,
        Keysym::Return | Keysym::KP_Enter => K::Accept,
        Keysym::Up | Keysym::KP_Up | Keysym::ISO_Left_Tab => K::Up,
        Keysym::Down | Keysym::KP_Down | Keysym::Tab => K::Down,
        Keysym::Page_Up | Keysym::KP_Page_Up => K::PageUp,
        Keysym::Page_Down | Keysym::KP_Page_Down => K::PageDown,
        Keysym::Home | Keysym::KP_Home => K::First,
        Keysym::End | Keysym::KP_End => K::Last,
        Keysym::BackSpace if ctrl => K::DeleteWord,
        Keysym::BackSpace => K::Backspace,
        Keysym::w if ctrl => K::DeleteWord,
        Keysym::u if ctrl => K::Clear,
        Keysym::n | Keysym::j if ctrl => K::Down,
        Keysym::p | Keysym::k if ctrl => K::Up,
        _ if ctrl => return None,
        other => K::Char(other.key_char().filter(|c| !c.is_control())?),
    })
}
