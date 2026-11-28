//! Parsing of key and button combos such as `Mod+Shift+Return` or `Mod+BTN_LEFT`.

use anyhow::{Context, bail};
use smithay::input::keyboard::{Keysym, ModifiersState, xkb};

/// The modifier that `Mod` in a bind stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKey {
    Super,
    Alt,
    Ctrl,
    Shift,
}

impl ModKey {
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "super" | "logo" | "win" | "meta" | "mod4" => ModKey::Super,
            "alt" | "mod1" => ModKey::Alt,
            "ctrl" | "control" => ModKey::Ctrl,
            "shift" => ModKey::Shift,
            _ => bail!("unknown modifier `{s}`"),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

impl Mods {
    pub fn from_state(state: &ModifiersState) -> Self {
        Mods {
            ctrl: state.ctrl,
            alt: state.alt,
            shift: state.shift,
            logo: state.logo,
        }
    }

    fn set(&mut self, key: ModKey) {
        match key {
            ModKey::Super => self.logo = true,
            ModKey::Alt => self.alt = true,
            ModKey::Ctrl => self.ctrl = true,
            ModKey::Shift => self.shift = true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    pub mods: Mods,
    pub key: Keysym,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonCombo {
    pub mods: Mods,
    /// Linux evdev button code (BTN_*).
    pub button: u32,
}

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

/// Splits `Mod+Shift+X` into its modifiers and the final key name.
fn split_combo(s: &str, mod_key: ModKey) -> anyhow::Result<(Mods, String)> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let Some((key, modifiers)) = parts.split_last() else {
        bail!("empty combo");
    };
    if key.is_empty() {
        bail!("combo `{s}` has no key");
    }
    let mut mods = Mods::default();
    for m in modifiers {
        if m.eq_ignore_ascii_case("mod") {
            mods.set(mod_key);
        } else {
            mods.set(ModKey::parse(m).with_context(|| format!("in combo `{s}`"))?);
        }
    }
    Ok((mods, key.to_string()))
}

pub fn keysym_from_name(name: &str) -> Option<Keysym> {
    // Single letters are matched against the unshifted (lowercase) keysym.
    let name = if name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic()) {
        name.to_ascii_lowercase()
    } else {
        name.to_string()
    };
    let sym = xkb::keysym_from_name(&name, xkb::KEYSYM_NO_FLAGS);
    if sym.raw() != xkb::keysyms::KEY_NoSymbol {
        return Some(sym);
    }
    let sym = xkb::keysym_from_name(&name, xkb::KEYSYM_CASE_INSENSITIVE);
    (sym.raw() != xkb::keysyms::KEY_NoSymbol).then_some(sym)
}

pub fn parse_key_combo(s: &str, mod_key: ModKey) -> anyhow::Result<KeyCombo> {
    let (mods, key) = split_combo(s, mod_key)?;
    let key = keysym_from_name(&key).with_context(|| format!("unknown key `{key}` in `{s}`"))?;
    Ok(KeyCombo { mods, key })
}

pub fn parse_button_combo(s: &str, mod_key: ModKey) -> anyhow::Result<ButtonCombo> {
    let (mods, key) = split_combo(s, mod_key)?;
    let button = match key.to_ascii_lowercase().as_str() {
        "btn_left" | "left" | "mouse_left" => BTN_LEFT,
        "btn_right" | "right" | "mouse_right" => BTN_RIGHT,
        "btn_middle" | "middle" | "mouse_middle" => BTN_MIDDLE,
        "btn_side" | "side" => BTN_SIDE,
        "btn_extra" | "extra" => BTN_EXTRA,
        other => bail!("unknown mouse button `{other}` in `{s}`"),
    };
    Ok(ButtonCombo { mods, button })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mod_combo() {
        let combo = parse_key_combo("Mod+Shift+Return", ModKey::Super).unwrap();
        assert!(combo.mods.logo && combo.mods.shift && !combo.mods.alt);
        assert_eq!(combo.key, Keysym::Return);
    }

    #[test]
    fn mod_follows_mod_key() {
        let combo = parse_key_combo("Mod+Q", ModKey::Alt).unwrap();
        assert!(combo.mods.alt && !combo.mods.logo);
        assert_eq!(combo.key, Keysym::q);
    }

    #[test]
    fn parses_bare_keys() {
        assert_eq!(
            parse_key_combo("XF86AudioRaiseVolume", ModKey::Super).unwrap().key,
            Keysym::XF86_AudioRaiseVolume
        );
        assert_eq!(parse_key_combo("Print", ModKey::Super).unwrap().key, Keysym::Print);
        assert_eq!(parse_key_combo("Mod+grave", ModKey::Super).unwrap().key, Keysym::grave);
        assert_eq!(parse_key_combo("Mod+1", ModKey::Super).unwrap().key, Keysym::_1);
        assert_eq!(parse_key_combo("Ctrl+Alt+F3", ModKey::Super).unwrap().key, Keysym::F3);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_key_combo("Mod+NotAKey", ModKey::Super).is_err());
        assert!(parse_key_combo("Hyper+Q", ModKey::Super).is_err());
        assert!(parse_key_combo("Mod+", ModKey::Super).is_err());
    }

    #[test]
    fn parses_buttons() {
        let combo = parse_button_combo("Mod+BTN_LEFT", ModKey::Super).unwrap();
        assert_eq!(combo.button, BTN_LEFT);
        assert!(combo.mods.logo);
    }
}
