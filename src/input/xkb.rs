//! The keyboard beyond keys: its layouts (switched with `keyboard-layout`, shown in the menu
//! island), Num Lock as the keymap is made, and its backlight (keys, and off when idle).

use std::time::Duration;

use smithay::input::keyboard::{Layout, xkb};

use crate::config::action::{BacklightCmd, LayoutCmd};
use crate::services::ServiceCmd;
use crate::state::{Oppas, State};

/// The layouts `[input.keyboard] layout` names ("us,hu" → us, hu).
pub fn configured_layouts(layout: &str) -> Vec<String> {
    layout.split(',').map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

/// The level a backlight key goes to from `level` (of `max`); `last_on` is the level it had
/// before it went off (0: none known).
pub fn backlight_step(cmd: BacklightCmd, level: i32, max: i32, last_on: i32) -> i32 {
    match cmd {
        BacklightCmd::Up => (level + 1).min(max),
        BacklightCmd::Down => (level - 1).max(0),
        BacklightCmd::Toggle if level > 0 => 0,
        BacklightCmd::Toggle if last_on > 0 => last_on.min(max),
        BacklightCmd::Toggle => max,
        BacklightCmd::Set(n) => n.clamp(0, max),
    }
}

impl State {
    /// `keyboard-layout next|prev|<n>`.
    pub fn keyboard_layout(&mut self, cmd: LayoutCmd) {
        let Some(keyboard) = self.oppas.seat.get_keyboard() else { return };
        keyboard.with_xkb_state(self, |mut cx| match cmd {
            LayoutCmd::Next => cx.cycle_next_layout(),
            LayoutCmd::Prev => cx.cycle_prev_layout(),
            LayoutCmd::Index(n) => cx.set_layout(Layout(n)),
        });
        self.oppas.refresh_kb_layout();
    }

    /// With `[input.keyboard] numlock`, Num Lock goes on (as the keymap is made: at the start
    /// and after a change).
    pub fn apply_numlock(&mut self) {
        if !self.oppas.config.input.keyboard.numlock {
            return;
        }
        let Some(keyboard) = self.oppas.seat.get_keyboard() else { return };
        let mods = keyboard.modifier_state().serialized;
        keyboard.with_xkb_state(self, |mut cx| {
            let index = {
                let xkb = cx.xkb().lock().unwrap();
                // SAFETY: the keymap is only read here, while the lock is held.
                unsafe { xkb.keymap() }.mod_get_index(xkb::MOD_NAME_NUM)
            };
            if index != xkb::MOD_INVALID {
                cx.set_modifier_mask(mods.depressed, mods.latched, mods.locked | (1 << index), mods.layout_effective);
            }
        });
    }
}

impl Oppas {
    /// Notes the keyboard's layouts and the one in use (the island shows it); cheap enough for
    /// every key (the group can change through xkb's own options too).
    pub fn refresh_kb_layout(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        let active = keyboard.modifier_state().serialized.layout_effective as usize;
        let names = configured_layouts(&self.config.input.keyboard.layout);
        if self.kb_layout.0 == active && self.kb_layout.1 == names {
            return;
        }
        self.kb_layout = (active, names);
        self.refresh_menu();
        self.refresh_panel();
    }

    /// The keyboard, mice and touchpads as `msg input` reports them: devices, layouts, key
    /// repeat, the backlight, and how scrolling is tuned each way.
    pub fn input_snapshot(&self) -> serde_json::Value {
        let input = &self.config.input;
        // oppas repeats keys itself, from these.
        let (repeat_delay, repeat_rate) = (input.keyboard.repeat_delay, input.keyboard.repeat_rate);
        let mods = self.seat.get_keyboard().map(|k| k.modifier_state());
        let tuning = |t: crate::input::pointer::AxisTuning| {
            serde_json::json!({ "vertical": t.vertical, "horizontal": t.horizontal, "invert_horizontal": t.invert_horizontal })
        };
        let (p, t) = (&input.pointer, &input.touchpad);
        serde_json::json!({
            "devices": self.input_devices,
            "layouts": self.kb_layout.1,
            "active_layout": self.kb_layout.0,
            "options": input.keyboard.options,
            "repeat": { "delay": repeat_delay, "rate": repeat_rate },
            "num_lock": mods.is_some_and(|m| m.num_lock),
            "backlight": self.services_state.kbd_backlight.map(|l| serde_json::json!({ "level": l.level, "max": l.max })),
            "backlight_dimmed": self.kbd_dimmed,
            "scroll": {
                "mouse": tuning(crate::input::pointer::axis_tuning(p.scroll_factor, p.scroll_factor_horizontal, p.natural_scroll, p.natural_scroll_horizontal, None)),
                "touchpad": tuning(crate::input::pointer::axis_tuning(t.scroll_factor, t.scroll_factor_horizontal, t.natural_scroll, t.natural_scroll_horizontal, None)),
            },
        })
    }

    /// `kbd-backlight up|down|toggle|set <n>`.
    pub fn kbd_backlight_cmd(&mut self, cmd: BacklightCmd) {
        let Some(light) = self.services_state.kbd_backlight else { return };
        self.kbd_dimmed = None;
        let level = backlight_step(cmd, light.level, light.max, self.kbd_last_on);
        self.services.send(ServiceCmd::KbdBacklight(level));
    }

    /// From the idle check: the backlight goes off after `[input.keyboard] backlight_off_after`
    /// seconds without input (remembering its level). Returns when to look again.
    pub fn kbd_backlight_idle(&mut self) -> Option<Duration> {
        let after = Duration::from_secs(self.config.input.keyboard.backlight_off_after);
        let light = self.services_state.kbd_backlight?;
        if after.is_zero() || light.level == 0 || self.kbd_dimmed.is_some() {
            return None;
        }
        let idle = self.last_activity.elapsed();
        if idle < after {
            return Some(after - idle);
        }
        self.kbd_dimmed = Some(light.level);
        self.services.send(ServiceCmd::KbdBacklight(0));
        None
    }

    /// Input after the backlight went off for being idle: it comes back (and the idle check
    /// counts towards turning it off again).
    pub fn kbd_backlight_wake(&mut self) {
        if let Some(level) = self.kbd_dimmed.take() {
            self.services.send(ServiceCmd::KbdBacklight(level));
            self.rearm_idle_timer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_from_the_config() {
        assert_eq!(configured_layouts("us, hu"), vec!["us", "hu"]);
        assert_eq!(configured_layouts(""), Vec::<String>::new());
    }

    #[test]
    fn backlight_keys_step_and_toggle() {
        assert_eq!(backlight_step(BacklightCmd::Up, 1, 2, 0), 2);
        assert_eq!(backlight_step(BacklightCmd::Up, 2, 2, 0), 2, "not past the brightest");
        assert_eq!(backlight_step(BacklightCmd::Down, 0, 2, 0), 0);
        assert_eq!(backlight_step(BacklightCmd::Toggle, 1, 2, 0), 0, "on: off");
        assert_eq!(backlight_step(BacklightCmd::Toggle, 0, 2, 1), 1, "off: back to its level");
        assert_eq!(backlight_step(BacklightCmd::Toggle, 0, 2, 0), 2, "the brightest when none is known");
        assert_eq!(backlight_step(BacklightCmd::Set(5), 0, 2, 0), 2);
    }
}
