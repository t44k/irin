//! Volume, microphone and brightness. The actions run `wpctl` and `brightnessctl` on a worker
//! thread, so a slow audio server never stalls the compositor; commands that pile up while one
//! runs (a held key) are merged into one call. The new value then shows in lebmenu for a moment.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc;

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::channel;

use crate::config::action::MediaAction;
use crate::state::{Lebedia, State};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsdKind {
    Volume,
    Mic,
    Brightness,
}

/// A value read back after a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Osd {
    pub kind: OsdKind,
    pub percent: u8,
    pub muted: bool,
}

/// What a batch read back: the values, and which one to flash in lebmenu (keys only; a slider
/// or a plain read shows nothing).
#[derive(Debug, Clone, Default, PartialEq)]
struct Readback {
    values: Vec<Osd>,
    flash: Option<OsdKind>,
}

const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";

pub struct Media {
    commands: Option<mpsc::Sender<MediaAction>>,
}

impl Media {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> Media {
        let (results, receiver) = channel::channel::<Readback>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(readback) = event {
                state.lebedia.levels_read(readback.values, readback.flash);
            }
        });
        let (commands, queue) = mpsc::channel::<MediaAction>();
        let spawned = std::thread::Builder::new().name("lebedia-media".into()).spawn(move || {
            crate::priority::background();
            while let Ok(first) = queue.recv() {
                let mut batch = vec![first];
                batch.extend(queue.try_iter());
                let readback = run(&merge(&batch));
                if !readback.values.is_empty() && results.send(readback).is_err() {
                    break;
                }
            }
        });
        let ok = inserted.is_ok() && spawned.is_ok();
        if !ok {
            tracing::warn!("no media worker");
        }
        Media { commands: ok.then_some(commands) }
    }
}

/// A batch of commands reduced to what to do once.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    volume: i32,
    toggle_mute: bool,
    toggle_mic: bool,
    brightness: i32,
    /// Absolute levels; they replace the steps before them.
    set_volume: Option<u8>,
    set_brightness: Option<u8>,
    /// What to flash afterwards: the last thing a key touched.
    show: Option<OsdKind>,
    /// What to read back.
    read: Vec<OsdKind>,
}

impl Plan {
    fn read(&mut self, kind: OsdKind) {
        if !self.read.contains(&kind) {
            self.read.push(kind);
        }
    }
}

fn merge(batch: &[MediaAction]) -> Plan {
    let mut plan = Plan::default();
    for action in batch {
        match *action {
            MediaAction::Volume(step) => {
                plan.volume += step;
                plan.show = Some(OsdKind::Volume);
            }
            MediaAction::VolumeMute => {
                plan.toggle_mute ^= true;
                plan.show = Some(OsdKind::Volume);
            }
            MediaAction::MicMute => {
                plan.toggle_mic ^= true;
                plan.show = Some(OsdKind::Mic);
            }
            MediaAction::Brightness(step) => {
                plan.brightness += step;
                plan.show = Some(OsdKind::Brightness);
            }
            MediaAction::SetVolume(level) => {
                plan.set_volume = Some(level);
                plan.volume = 0;
                plan.read(OsdKind::Volume);
            }
            MediaAction::SetBrightness(level) => {
                plan.set_brightness = Some(level);
                plan.brightness = 0;
                plan.read(OsdKind::Brightness);
            }
            MediaAction::Read => {
                plan.read(OsdKind::Volume);
                plan.read(OsdKind::Mic);
                plan.read(OsdKind::Brightness);
            }
        }
    }
    if let Some(kind) = plan.show {
        plan.read(kind);
    }
    plan
}

fn command(program: &str, args: &[&str]) -> Option<String> {
    match Command::new(program).args(args).output() {
        Ok(output) if output.status.success() => Some(String::from_utf8_lossy(&output.stdout).into_owned()),
        Ok(output) => {
            tracing::debug!("{program} {args:?}: {}", String::from_utf8_lossy(&output.stderr).trim());
            None
        }
        Err(err) => {
            tracing::warn!("couldn't run {program}: {err}");
            None
        }
    }
}

fn step_arg(step: i32) -> String {
    format!("{}%{}", step.unsigned_abs(), if step > 0 { '+' } else { '-' })
}

fn run(plan: &Plan) -> Readback {
    if let Some(level) = plan.set_volume {
        command("wpctl", &["set-volume", "-l", "1.0", SINK, &format!("{level}%")]);
    }
    if let Some(level) = plan.set_brightness {
        // Keep the screen from going fully dark from a slider dragged to the left.
        command("brightnessctl", &["-q", "-n", "set", &format!("{}%", level.max(1))]);
    }
    if plan.volume != 0 {
        command("wpctl", &["set-volume", "-l", "1.0", SINK, &step_arg(plan.volume)]);
        if plan.volume > 0 {
            // Turning it up means you want to hear it.
            command("wpctl", &["set-mute", SINK, "0"]);
        }
    }
    if plan.toggle_mute {
        command("wpctl", &["set-mute", SINK, "toggle"]);
    }
    if plan.toggle_mic {
        command("wpctl", &["set-mute", SOURCE, "toggle"]);
    }
    if plan.brightness != 0 {
        command("brightnessctl", &["-q", "-n", "set", &step_arg(plan.brightness)]);
    }
    let read = |kind: OsdKind| -> Option<Osd> {
        let (percent, muted) = match kind {
            OsdKind::Volume => parse_wpctl_volume(&command("wpctl", &["get-volume", SINK])?)?,
            OsdKind::Mic => parse_wpctl_volume(&command("wpctl", &["get-volume", SOURCE])?)?,
            OsdKind::Brightness => (read_backlight(Path::new("/sys/class/backlight"))?, false),
        };
        Some(Osd { kind, percent, muted })
    };
    Readback { values: plan.read.iter().filter_map(|&kind| read(kind)).collect(), flash: plan.show }
}

/// `Volume: 0.45 [MUTED]` → (45, true).
pub fn parse_wpctl_volume(text: &str) -> Option<(u8, bool)> {
    let rest = text.trim().strip_prefix("Volume:")?;
    let value: f64 = rest.split_whitespace().next()?.parse().ok()?;
    Some(((value * 100.0).round().clamp(0.0, 150.0) as u8, rest.contains("[MUTED]")))
}

/// The first backlight's brightness in percent.
fn read_backlight(root: &Path) -> Option<u8> {
    let mut devices: Vec<_> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    devices.sort();
    devices.into_iter().find_map(|dir| {
        let read = |name: &str| -> Option<f64> { std::fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok() };
        let (now, max) = (read("brightness")?, read("max_brightness")?);
        (max > 0.0).then(|| (now / max * 100.0).round().clamp(0.0, 100.0) as u8)
    })
}

impl Lebedia {
    pub fn media_action(&mut self, action: MediaAction) {
        if let Some(commands) = &self.media.commands {
            let _ = commands.send(action);
        }
    }

    /// Remembers read-back levels; a key's change also flashes its widget in lebmenu, even
    /// when the value stayed the same (turning the volume up at 100% still shows it).
    fn levels_read(&mut self, values: Vec<Osd>, flash: Option<OsdKind>) {
        let levels = &mut self.lebmenu.levels;
        for osd in values {
            match osd.kind {
                OsdKind::Volume => levels.volume = Some((osd.percent, osd.muted)),
                OsdKind::Mic => levels.mic = Some((osd.percent, osd.muted)),
                OsdKind::Brightness => levels.brightness = Some(osd.percent),
            }
        }
        let widget = flash.map(|kind| match kind {
            OsdKind::Volume => "volume",
            OsdKind::Mic => "mic",
            OsdKind::Brightness => "brightness",
        });
        match widget {
            Some(widget) if self.config.menu.temporary.iter().any(|w| w == widget) => self.flash_widget(widget, None),
            _ => self.refresh_menu(),
        }
        self.refresh_panel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_repeats_into_one_call() {
        let plan = merge(&[
            MediaAction::Volume(5),
            MediaAction::Volume(5),
            MediaAction::Volume(-5),
            MediaAction::VolumeMute,
            MediaAction::VolumeMute,
        ]);
        assert_eq!(plan, Plan { volume: 5, show: Some(OsdKind::Volume), read: vec![OsdKind::Volume], ..Plan::default() });
        let plan = merge(&[MediaAction::MicMute, MediaAction::Brightness(-10)]);
        assert!(plan.toggle_mic);
        assert_eq!(plan.brightness, -10);
        assert_eq!(plan.show, Some(OsdKind::Brightness));
        // A slider's absolute level replaces earlier steps; on its own it reads back without flashing.
        let plan = merge(&[MediaAction::Volume(5), MediaAction::SetVolume(30)]);
        assert_eq!((plan.volume, plan.set_volume), (0, Some(30)));
        let plan = merge(&[MediaAction::SetVolume(30), MediaAction::Read]);
        assert_eq!(plan.show, None);
        assert_eq!(plan.read, vec![OsdKind::Volume, OsdKind::Mic, OsdKind::Brightness]);
        assert_eq!(step_arg(10), "10%+");
        assert_eq!(step_arg(-5), "5%-");
    }

    #[test]
    fn parses_wpctl_and_backlight() {
        assert_eq!(parse_wpctl_volume("Volume: 0.15\n"), Some((15, false)));
        assert_eq!(parse_wpctl_volume("Volume: 0.45 [MUTED]\n"), Some((45, true)));
        assert_eq!(parse_wpctl_volume("garbage"), None);
        let root = std::env::temp_dir().join(format!("lebedia-bl-{}", std::process::id()));
        let dev = root.join("intel_backlight");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("brightness"), "124\n").unwrap();
        std::fs::write(dev.join("max_brightness"), "496\n").unwrap();
        assert_eq!(read_backlight(&root), Some(25));
        std::fs::remove_dir_all(&root).ok();
    }
}
