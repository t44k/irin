use smithay::backend::input::InputTime;
use smithay::input::keyboard::Keysym;

use crate::config::Action;
use crate::config::action::{Shortcut, Toggle, WorkspaceTarget};
use crate::state::State;
use crate::wm::{WorkspaceId, WorkspaceKind};

impl State {
    pub fn do_action(&mut self, action: Action, time: InputTime) {
        tracing::debug!(?action, "action");
        let lb = &mut self.oppas;
        use crate::power::session::SessionAction;
        let allowed_locked = matches!(
            action,
            Action::Spawn(_)
                | Action::ScreenshotThaw
                | Action::Dpms(_)
                | Action::Media(_)
                | Action::Quit(_)
                | Action::Lid(_)
                | Action::Player(_)
                | Action::Session(SessionAction::Suspend | SessionAction::Reboot | SessionAction::PowerOff)
        );
        if lb.is_locked() && !allowed_locked {
            return;
        }
        match action {
            Action::Keys(cmd) => self.overlay_action(|lb| lb.keys_cmd(cmd)),
            Action::KeyboardLayout(cmd) => self.keyboard_layout(cmd),
            Action::Opacity(cmd) => self.oppas.opacity_cmd(cmd),
            Action::WindowSettings => self.oppas.toggle_window_settings(),
            Action::KbdBacklight(cmd) => self.oppas.kbd_backlight_cmd(cmd),
            Action::Spawn(cmd) => {
                crate::spawn::spawn_shell(lb, &cmd);
            }
            Action::Screenshot { target, edit } => lb.screenshot(target, edit),
            Action::ScreenshotThaw => lb.thaw_screens(),
            Action::Close(id) => {
                if let Some(id) = id.map(crate::wm::WindowId).or_else(|| lb.focused_window()) {
                    lb.close_window(id);
                }
            }
            Action::Quit(cmd) => self.overlay_action(|lb| lb.quit_cmd(cmd)),
            Action::Reload => self.reload_config(),
            Action::Focus(dir) => {
                // Past the edge of the set, focus moves to the next output that way.
                if !lb.focus_dir(dir) {
                    lb.focus_output(&crate::config::action::OutputTarget::Dir(dir));
                }
            }
            Action::FocusOrSet(dir) => lb.focus_or_set(dir),
            Action::Rail(mode) => lb.rail_cmd(mode),
            Action::FocusNext => lb.focus_cycle(true),
            Action::FocusPrev => lb.focus_cycle(false),
            Action::Move(dir) => {
                lb.move_dir(dir);
            }
            Action::MoveOrBoard(dir) => lb.move_or_board(dir),
            Action::Resize { dir, px } => lb.resize_dir(dir, f64::from(px)),
            Action::ToggleSplit => lb.toggle_split(),
            Action::Layout(name) => lb.set_layout(&name),
            Action::Group(cmd) => lb.group_cmd(cmd),
            Action::Place(cmd) => lb.place_cmd(cmd),
            Action::Expand(cmd) => lb.expand_cmd(cmd),
            Action::MoveToSet { target, silent } => lb.move_to_set(target, silent),
            Action::SetMove(dir) => lb.set_move(dir),
            Action::WorkspaceMove(next) => lb.workspace_move(next),
            Action::Workspace(target) => lb.workspace_action(&target),
            Action::MoveToWorkspace { target, silent } => {
                if let Some(id) = lb.focused_window()
                    && let Some(ws) = self.resolve_workspace(&target)
                {
                    self.oppas.move_window_to_workspace(id, ws, silent);
                }
            }
            Action::ToggleSpecial(name) => lb.toggle_special(&name),
            Action::MoveToSpecial(name) => {
                if let Some(id) = lb.focused_window() {
                    let ws = lb.special_workspace(&name);
                    let already_there = lb.window(id).is_some_and(|w| w.workspace == ws);
                    if already_there {
                        // Moving out of the special workspace sends it back to the regular one.
                        if let Some(output) = lb.active_output()
                            && let Some(regular) = lb.output_state(&output).map(|o| o.workspace)
                        {
                            lb.move_window_to_workspace(id, regular, true);
                        }
                    } else {
                        lb.move_window_to_workspace(id, ws, true);
                    }
                }
            }
            Action::Stage(cmd) => lb.stage_cmd(cmd),
            Action::Fullscreen => {
                if let Some(id) = lb.focused_window() {
                    let fullscreen = lb.window(id).is_some_and(|w| w.fullscreen);
                    lb.set_fullscreen(id, !fullscreen);
                }
            }
            Action::Maximize => {
                if let Some(id) = lb.focused_window() {
                    let maximized = lb.window(id).is_some_and(|w| w.maximized);
                    lb.set_maximized(id, !maximized);
                }
            }
            Action::ToggleFloating => {
                if let Some(id) = lb.focused_window() {
                    lb.toggle_floating(id);
                }
            }
            Action::Pin => {
                if let Some(id) = lb.focused_window() {
                    lb.toggle_pin(id);
                }
            }
            Action::FocusOutput(target) => lb.focus_output(&target),
            Action::MoveToOutput(target) => lb.move_to_output(&target),
            Action::SendShortcut(shortcut) => self.send_clipboard_key(shortcut, time),
            Action::Clipboard(action) => {
                use crate::config::action::{ClipAction, PickCmd};
                let paste = matches!(action, ClipAction::Paste(_) | ClipAction::Pick(PickCmd::Paste));
                // A paste goes into the window behind the control center.
                if paste && lb.oppmenu.panel.is_open() {
                    lb.close_panel();
                }
                if lb.clip_action(action) && paste {
                    self.send_clipboard_key(Shortcut::Paste, time);
                }
            }
            Action::Dpms(toggle) => {
                let on = match toggle {
                    Toggle::On => true,
                    Toggle::Off => false,
                    Toggle::Toggle => !lb.monitors_active,
                };
                lb.monitors_active = on;
                if !on {
                    lb.start_wake_grace();
                }
                self.backend.set_monitors_active(on);
                if on {
                    self.oppas.queue_redraw_all();
                }
            }
            Action::Launcher(cmd) => {
                // Opened from the placement indicator (Mod+Alt+Space): it stays meanwhile.
                lb.placing_launcher();
                lb.launcher_cmd(cmd);
            }
            Action::Menu(cmd) => {
                lb.menu_cmd(cmd);
                self.run_effects();
            }
            Action::Lock => lb.lock_now(),
            Action::KeepAwake(level) => {
                let level = level.unwrap_or_else(|| lb.keep_awake.next());
                lb.set_keep_awake(level);
            }
            Action::Session(action) => lb.session_action(action),
            Action::Lid(closed) => self.on_lid(closed),
            Action::Notifications(action) => lb.notify_action(action),
            Action::PointerMove(x, y) => {
                let pos = smithay::utils::Point::from((x, y));
                let under = if self.oppas.dragging.is_some() { None } else { self.oppas.pointer_focus_hover(pos) };
                self.pointer_moved_to(pos, under, smithay::utils::SERIAL_COUNTER.next_serial(), time);
            }
            Action::PointerClick(button) => {
                use smithay::backend::input::ButtonState;
                self.pointer_button(button, ButtonState::Pressed, time);
                self.pointer_button(button, ButtonState::Released, time);
            }
            Action::PointerScroll(dx, dy) => {
                let pos = lb.pointer_location();
                if lb.panel_hit(pos) {
                    lb.panel_axis(pos, dx, dy, true);
                    self.run_effects();
                }
            }
            Action::PointerButton(button, pressed) => {
                use smithay::backend::input::ButtonState;
                self.pointer_button(button, if pressed { ButtonState::Pressed } else { ButtonState::Released }, time);
            }
            Action::Touch(cmd) => self.touch_test(cmd),
            Action::Key(cmd, sym) => self.key_test(cmd, sym, time),
            Action::Switcher(cmd) => self.overlay_action(|lb| lb.switcher_cmd(cmd)),
            Action::Overview(cmd) => self.overlay_action(|lb| lb.overview_cmd(cmd)),
            Action::Share(cmd) => self.overlay_action(|lb| lb.share_cmd(cmd)),
            Action::Night(cmd) => {
                use crate::config::action::NightCmd;
                match cmd {
                    NightCmd::Set(on) => lb.set_night(on, false),
                    NightCmd::Auto => lb.set_night(None, true),
                    NightCmd::Preview(kelvin) => {
                        lb.night.preview = kelvin.map(|k| k.clamp(crate::config::NIGHT_MIN_K, crate::config::NIGHT_MAX_K));
                        lb.rearm_night_timer();
                    }
                }
            }
            Action::Player(cmd) => lb.player_cmd(cmd),
            Action::Plugin(id, args) => lb.plugin_ipc(&id, args),
            Action::Weather(None) => lb.refresh_weather(),
            Action::Weather(Some(place)) => lb.set_weather_place(place),
            Action::PowerProfile(profile) => {
                let profile = profile.or_else(|| {
                    let profiles = lb.services_state.profiles.as_ref()?;
                    let current = profiles.available.iter().position(|p| *p == profiles.active)?;
                    profiles.available.get((current + 1) % profiles.available.len()).cloned()
                });
                if let Some(profile) = profile {
                    lb.services.send(crate::services::ServiceCmd::SetProfile(profile));
                }
            }
            Action::Media(action) => lb.media_action(action),
            Action::MoveWindow | Action::ResizeWindow => (),
        }
        self.apply_pending_focus();
        self.apply_pending_warp();
    }

    fn resolve_workspace(&mut self, target: &WorkspaceTarget) -> Option<WorkspaceId> {
        let lb = &mut self.oppas;
        let output = lb.active_output()?;
        let current = lb.output_state(&output)?.workspace;
        let index = match lb.workspace(current).map(|w| &w.kind) {
            Some(WorkspaceKind::Regular(i)) => *i,
            _ => 1,
        };
        Some(match target {
            WorkspaceTarget::Index(i) => lb.regular_workspace(*i),
            WorkspaceTarget::Next => lb.regular_workspace(index + 1),
            WorkspaceTarget::Prev if index > 1 => lb.regular_workspace(index - 1),
            WorkspaceTarget::Prev => return None,
            WorkspaceTarget::Back => lb.output_state(&output)?.previous_workspace?,
        })
    }
}
