//! The laptop lid: closing it turns the built-in panel off (always: with an external monitor
//! logind leaves the lid alone, so someone has to), and locks when no screen stays on.
//! Whether the machine then sleeps is logind's call, held off by the Lid keep-awake level.

use smithay::output::Output;

use crate::state::{Lebedia, State};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LidEffect {
    PanelsOff(Vec<String>),
    PanelsOn(Vec<String>),
    Lock,
    Activity,
}

/// What a lid change does. `panels`: the built-in outputs; `others_lit`: whether another
/// output stays on.
pub fn lid_changed(closed: bool, panels: &[String], others_lit: bool, lock_on_close: bool, locked: bool) -> Vec<LidEffect> {
    if !closed {
        return vec![LidEffect::PanelsOn(panels.to_vec()), LidEffect::Activity];
    }
    let mut effects = vec![LidEffect::PanelsOff(panels.to_vec())];
    if lock_on_close && !locked && !others_lit {
        effects.push(LidEffect::Lock);
    }
    effects
}

/// Whether `name` is a built-in panel: `[idle] lid_output`, else eDP, LVDS and DSI connectors.
pub fn is_panel(name: &str, configured: Option<&str>) -> bool {
    match configured {
        Some(configured) => name == configured,
        None => ["eDP", "LVDS", "DSI"].iter().any(|prefix| name.starts_with(prefix)),
    }
}

/// The lid's state from ACPI, for startup (libinput only reports changes).
pub fn acpi_lid_closed() -> Option<bool> {
    let dir = std::fs::read_dir("/proc/acpi/button/lid").ok()?;
    for entry in dir.flatten() {
        if let Ok(state) = std::fs::read_to_string(entry.path().join("state")) {
            return Some(state.contains("closed"));
        }
    }
    None
}

impl State {
    pub fn on_lid(&mut self, closed: bool) {
        let lb = &self.lebedia;
        let configured = lb.config.idle.lid_output.clone();
        let panels: Vec<Output> =
            lb.outputs.iter().map(|o| o.output.clone()).filter(|o| is_panel(&o.name(), configured.as_deref())).collect();
        let names: Vec<String> = panels.iter().map(|o| o.name()).collect();
        let others_lit = lb.monitors_active && lb.outputs.iter().any(|o| !names.contains(&o.output.name()) && !o.lid_off);
        tracing::info!("lid {}", if closed { "closed" } else { "opened" });
        for effect in lid_changed(closed, &names, others_lit, lb.config.idle.lock_on_lid_close, lb.is_locked()) {
            match effect {
                LidEffect::PanelsOff(_) => {
                    for output in &panels {
                        if let Some(os) = self.lebedia.output_state_mut(output) {
                            os.lid_off = true;
                        }
                        self.backend.set_output_power(output, false);
                    }
                }
                LidEffect::PanelsOn(_) => {
                    for output in &panels {
                        if let Some(os) = self.lebedia.output_state_mut(output) {
                            os.lid_off = false;
                        }
                        self.backend.set_output_power(output, true);
                    }
                    self.lebedia.queue_redraw_all();
                }
                LidEffect::Lock => self.lebedia.lock_now(),
                LidEffect::Activity => {
                    self.lebedia.idle_notifier_state.notify_activity(&self.lebedia.seat);
                    self.lebedia.last_activity = std::time::Instant::now();
                    self.lebedia.wake_grace_until = None;
                    self.wake_monitors();
                }
            }
        }
        self.lebedia.check_sleep_wait();
        self.lebedia.maybe_confirm_lock();
    }
}

impl Lebedia {
    /// Whether `output` shows anything (not turned off by DPMS or the lid).
    pub fn output_lit(&self, output: &Output) -> bool {
        self.monitors_active && self.output_state(output).is_some_and(|o| !o.lid_off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_and_opening() {
        let panel = vec!["eDP-1".to_string()];
        assert_eq!(
            lid_changed(true, &panel, false, true, false),
            vec![LidEffect::PanelsOff(panel.clone()), LidEffect::Lock]
        );
        // Docked: the external monitor stays on, so no lock.
        assert_eq!(lid_changed(true, &panel, true, true, false), vec![LidEffect::PanelsOff(panel.clone())]);
        assert_eq!(lid_changed(true, &panel, false, false, false), vec![LidEffect::PanelsOff(panel.clone())]);
        assert_eq!(lid_changed(true, &panel, false, true, true), vec![LidEffect::PanelsOff(panel.clone())]);
        assert_eq!(lid_changed(false, &panel, true, true, true), vec![LidEffect::PanelsOn(panel), LidEffect::Activity]);
        assert!(is_panel("eDP-1", None) && !is_panel("DP-3", None));
        assert!(is_panel("DP-3", Some("DP-3")) && !is_panel("eDP-1", Some("DP-3")));
    }
}
