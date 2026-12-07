//! The built-in plugins.

mod audio;
mod bluetooth;
mod clipboard;
mod clock;
mod display;
mod home;
mod launcher;
mod media;
pub(crate) use media::art as media_art;
mod input;
mod monitors;
mod notifications;
mod power;
mod screenshot;
mod settings;
mod system;
mod weather;
mod wifi;
mod workspace;

use super::plugin::Plugin;

/// One of each, in tab order.
pub fn builtin() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(home::Home::new()),
        Box::new(clock::Clock::new()),
        Box::new(workspace::Workspace::new()),
        Box::new(power::Power::new()),
        Box::new(monitors::Monitors::new()),
        Box::new(input::Input::new()),
        Box::new(wifi::Wifi::new()),
        Box::new(bluetooth::Bluetooth::new()),
        Box::new(media::Media::new()),
        Box::new(weather::Weather::new()),
        Box::new(notifications::Notifications::new()),
        Box::new(clipboard::Clipboard::new()),
        Box::new(audio::Audio::new()),
        Box::new(display::Display::new()),
        Box::new(system::System::new()),
        Box::new(launcher::Launcher::new()),
        Box::new(screenshot::Screenshot::new()),
        Box::new(settings::Settings::new()),
    ]
}

/// Ids of the built-in plugins: an installed plugin can't take one.
pub const BUILTIN_PLUGINS: &[&str] = &[
    "home", "clock", "workspace", "power", "monitors", "input", "wifi", "bluetooth", "media", "weather", "notifications", "clipboard",
    "audio", "display", "system", "launcher", "screenshot", "settings",
];

/// Ids of the built-in widgets, for checking `[menu]` lanes; external ones are `plugin:widget`.
pub const BUILTIN_WIDGETS: &[&str] = &[
    "clock", "date", "workspace", "battery", "power-profile", "keep-awake", "wifi", "bluetooth", "media", "weather",
    "volume", "mic", "brightness", "cpu", "memory", "temperature", "fans", "keyboard-layout", "launcher", "notifications",
];

/// Ids of the built-in toolbar buttons, for checking `[menu] toolbar`.
pub const BUILTIN_TOOLS: &[&str] = &[
    "launcher", "screenshot", "wifi", "bluetooth", "keep-awake", "night", "notifications", "dnd", "clipboard", "settings", "power",
    "lock",
];

/// A glyph from a ramp, by percent.
pub(super) fn ramp(glyphs: &[&'static str], percent: u8) -> &'static str {
    let last = glyphs.len().saturating_sub(1);
    glyphs[(usize::from(percent.min(100)) * last + 50) / 100]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_ids_are_listed() {
        let ids: Vec<String> = builtin().iter().map(|p| p.info().id.clone()).collect();
        assert_eq!(ids, BUILTIN_PLUGINS.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    }
}
