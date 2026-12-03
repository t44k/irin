//! Colors. A Material 3 palette (from the wallpaper, the system accent or built in) is resolved
//! into the handful of colors oppas draws with; config keys can override any of them with a
//! hex color or a role name.

pub mod extract;
pub mod system;
pub mod worker;

use serde::Deserialize;

use crate::config::{Color, Config};

macro_rules! roles {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// Material 3 color roles, named as in noctalia and Material's own docs.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Role { $($variant),* }

        impl Role {
            pub const ALL: &[Role] = &[$(Role::$variant),*];

            pub fn name(self) -> &'static str {
                match self { $(Role::$variant => $name),* }
            }

            pub fn from_name(name: &str) -> Option<Role> {
                match name { $($name => Some(Role::$variant),)* _ => None }
            }
        }
    };
}

roles! {
    Primary => "primary",
    OnPrimary => "on_primary",
    PrimaryContainer => "primary_container",
    OnPrimaryContainer => "on_primary_container",
    Secondary => "secondary",
    OnSecondary => "on_secondary",
    SecondaryContainer => "secondary_container",
    OnSecondaryContainer => "on_secondary_container",
    Tertiary => "tertiary",
    OnTertiary => "on_tertiary",
    TertiaryContainer => "tertiary_container",
    OnTertiaryContainer => "on_tertiary_container",
    Error => "error",
    OnError => "on_error",
    ErrorContainer => "error_container",
    OnErrorContainer => "on_error_container",
    Background => "background",
    OnBackground => "on_background",
    Surface => "surface",
    OnSurface => "on_surface",
    SurfaceVariant => "surface_variant",
    OnSurfaceVariant => "on_surface_variant",
    SurfaceDim => "surface_dim",
    SurfaceBright => "surface_bright",
    SurfaceContainerLowest => "surface_container_lowest",
    SurfaceContainerLow => "surface_container_low",
    SurfaceContainer => "surface_container",
    SurfaceContainerHigh => "surface_container_high",
    SurfaceContainerHighest => "surface_container_highest",
    Outline => "outline",
    OutlineVariant => "outline_variant",
    Shadow => "shadow",
    Scrim => "scrim",
    InverseSurface => "inverse_surface",
    InverseOnSurface => "inverse_on_surface",
    InversePrimary => "inverse_primary",
    // Not Material's: worked out from the error colour and the primary (see `Palette::from_fn`).
    Warning => "warning",
}

/// One color per role.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    pub dark: bool,
    colors: Vec<Color>,
}

impl Palette {
    pub fn get(&self, role: Role) -> Color {
        self.colors[role as usize]
    }

    /// Builds a palette from a role lookup; roles it doesn't know are black, but for the
    /// warning colour, which is worked out from the error colour and the primary.
    pub fn from_fn(dark: bool, mut color: impl FnMut(Role) -> Option<Color>) -> Palette {
        let given: Vec<Option<Color>> = Role::ALL.iter().map(|&role| color(role)).collect();
        let mut colors: Vec<Color> = given.iter().map(|c| c.unwrap_or(Color([0.0, 0.0, 0.0, 1.0]))).collect();
        if given[Role::Warning as usize].is_none() {
            colors[Role::Warning as usize] = extract::warning_from(colors[Role::Error as usize], colors[Role::Primary as usize]);
        }
        Palette { dark, colors }
    }

    /// oppas's own dark palette, used with `[theme] source = "config"` and until a generated
    /// one is ready. Its roles match the colors oppas always had.
    pub fn builtin() -> Palette {
        Palette::from_fn(true, |role| {
            let hex = match role {
                Role::Primary => 0xc4a7e7,
                Role::OnPrimary => 0x2e1f42,
                Role::PrimaryContainer => 0x4c3d66,
                Role::OnPrimaryContainer => 0xebdcff,
                Role::Secondary => 0xccc2db,
                Role::OnSecondary => 0x332d41,
                Role::SecondaryContainer => 0x4a4458,
                Role::OnSecondaryContainer => 0xe8def8,
                Role::Tertiary => 0xf0b89a,
                Role::OnTertiary => 0x4a2512,
                Role::TertiaryContainer => 0x663b26,
                Role::OnTertiaryContainer => 0xffdbcb,
                Role::Error => 0xeb7091,
                Role::OnError => 0x4d0d1d,
                Role::ErrorContainer => 0x6e2235,
                Role::OnErrorContainer => 0xffd9df,
                Role::Background | Role::Surface | Role::SurfaceDim => 0x121217,
                Role::OnBackground | Role::OnSurface => 0xe0def5,
                Role::SurfaceVariant => 0x33303f,
                Role::OnSurfaceVariant => 0x8f8cab,
                Role::SurfaceBright => 0x383547,
                Role::SurfaceContainerLowest => 0x0e0e13,
                Role::SurfaceContainerLow => 0x17151f,
                Role::SurfaceContainer => 0x1a1724,
                Role::SurfaceContainerHigh => 0x1f1c29,
                Role::SurfaceContainerHighest => 0x292636,
                Role::Outline => 0x737087,
                Role::OutlineVariant => 0x45475a,
                Role::Shadow | Role::Scrim => 0x000000,
                Role::InverseSurface => 0xe6e3f5,
                Role::InverseOnSurface => 0x262430,
                Role::InversePrimary => 0x6b558c,
                Role::Warning => return None,
            };
            Some(Color::from_rgb(hex))
        })
    }
}

/// A color in the config: `"#rrggbb"`, `"#rrggbbaa"`, a role (`"primary"`) or a role with an
/// alpha (`"on_surface/0.35"`).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub enum ColorRef {
    Hex(Color),
    Role(Role, Option<f32>),
}

// Colours come from parsing, never NaN: equal values have equal bits.
impl Eq for ColorRef {}

impl std::hash::Hash for ColorRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            ColorRef::Hex(color) => color.0.map(f32::to_bits).hash(state),
            ColorRef::Role(role, alpha) => {
                role.hash(state);
                alpha.map(f32::to_bits).hash(state);
            }
        }
    }
}

impl From<Role> for ColorRef {
    fn from(role: Role) -> ColorRef {
        ColorRef::Role(role, None)
    }
}

impl ColorRef {
    pub fn resolve(self, palette: &Palette) -> Color {
        match self {
            ColorRef::Hex(color) => color,
            ColorRef::Role(role, alpha) => {
                let color = palette.get(role);
                alpha.map_or(color, |a| color.with_alpha(a))
            }
        }
    }
}

impl TryFrom<String> for ColorRef {
    type Error = anyhow::Error;

    fn try_from(s: String) -> anyhow::Result<Self> {
        let text = s.trim();
        if text.starts_with('#') {
            return Ok(ColorRef::Hex(Color::try_from(text.to_string())?));
        }
        let (name, alpha) = match text.split_once('/') {
            Some((name, alpha)) => {
                let alpha: f32 = alpha.trim().parse().map_err(|_| anyhow::anyhow!("bad alpha in `{s}`"))?;
                if !(0.0..=1.0).contains(&alpha) {
                    anyhow::bail!("alpha in `{s}` must be between 0 and 1");
                }
                (name.trim(), Some(alpha))
            }
            None => (text, None),
        };
        match Role::from_name(name) {
            Some(role) => Ok(ColorRef::Role(role, alpha)),
            // Plain hex without the `#` still works, as it always did.
            None if alpha.is_none() => Ok(ColorRef::Hex(Color::try_from(text.to_string()).map_err(|_| {
                anyhow::anyhow!("unknown color `{s}`: expected #rrggbb, #rrggbbaa or a role like `primary`")
            })?)),
            None => anyhow::bail!("unknown color role `{name}`"),
        }
    }
}

/// Text that reads on a `fill`: the role's own on-colour (`primary` → `on_primary`,
/// `on_primary` → `primary`, the surfaces → `on_surface`), else near-black or white, whichever
/// stands out more from the fill.
pub fn ink_on(fill: ColorRef, palette: &Palette) -> Color {
    if let ColorRef::Role(role, _) = fill {
        let name = role.name();
        let on = match name.strip_prefix("on_") {
            Some(rest) => rest.to_string(),
            None if name.starts_with("surface") || name == "background" => "on_surface".into(),
            None => format!("on_{name}"),
        };
        if let Some(on) = Role::from_name(&on) {
            return palette.get(on);
        }
    }
    let [r, g, b, _] = fill.resolve(palette).0;
    let linear = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    // Where black and white contrast equally (WCAG).
    if luminance > 0.179 { Color([0.08, 0.08, 0.1, 1.0]) } else { Color([1.0, 1.0, 1.0, 1.0]) }
}

/// `[theme]`: where the palette comes from.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    pub source: ThemeSource,
    pub mode: ThemeMode,
    pub scheme: SchemeKind,
    /// -1 (less) to 1 (more contrast).
    pub contrast: f64,
    /// Opacity of the menubar, panel and launcher backgrounds.
    pub opacity: f32,
    /// The seed color for `source = "seed"`.
    pub seed: Option<Color>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        ThemeConfig {
            source: ThemeSource::Wallpaper,
            mode: ThemeMode::Dark,
            scheme: SchemeKind::TonalSpot,
            contrast: 0.0,
            opacity: 0.88,
            seed: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeSource {
    /// Generated from `[background] image`.
    Wallpaper,
    /// Generated from the desktop's accent color (GTK or KDE settings).
    System,
    /// Generated from `[theme] seed`.
    Seed,
    /// oppas's built-in palette; colors set in the config still override it.
    Config,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeMode {
    Dark,
    Light,
    /// Follows the desktop's dark/light preference.
    Auto,
}

/// Material's dynamic scheme variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SchemeKind {
    TonalSpot,
    Vibrant,
    Expressive,
    Content,
    Fidelity,
    Neutral,
    Monochrome,
    Rainbow,
    FruitSalad,
}

/// The colors oppas draws with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    /// Active border, selections, bars.
    pub accent: Color,
    /// Text on the accent.
    pub on_accent: Color,
    pub inactive: Color,
    /// Menubar, panel and launcher background.
    pub bg: Color,
    pub fg: Color,
    pub dim: Color,
    pub highlight: Color,
    pub titlebar: Color,
    pub warning: Color,
    /// Special workspaces ("S").
    pub special: Color,
    /// Borders of pinned windows and boards, focused and not.
    pub pinned: Color,
    pub pinned_inactive: Color,
}

/// The palette plus the resolved colors; `generation` changes whenever either does, for cache keys.
#[derive(Debug, Clone)]
pub struct Theme {
    pub generation: u64,
    pub palette: Palette,
    pub colors: Colors,
}

impl Theme {
    pub fn new(palette: Palette, config: &Config) -> Theme {
        let colors = resolve(&palette, config);
        Theme { generation: 1, palette, colors }
    }

    /// Re-resolves after a config or palette change; bumps the generation if anything moved.
    pub fn update(&mut self, palette: Option<Palette>, config: &Config) {
        if let Some(palette) = palette {
            self.palette = palette;
        }
        let colors = resolve(&self.palette, config);
        if colors != self.colors {
            self.colors = colors;
            self.generation += 1;
        }
    }
}

/// Palette roles, overridden by explicit config colors.
pub fn resolve(palette: &Palette, config: &Config) -> Colors {
    let (deco, ui) = (&config.decoration, &config.ui);
    let pick = |over: Option<ColorRef>, default: Color| over.map_or(default, |c| c.resolve(palette));
    let on_surface = palette.get(Role::OnSurface);
    Colors {
        accent: pick(deco.active_border, palette.get(Role::Primary)),
        on_accent: palette.get(Role::OnPrimary),
        inactive: pick(deco.inactive_border, palette.get(Role::OutlineVariant)),
        bg: pick(ui.bg, palette.get(Role::SurfaceContainer).with_alpha(config.theme.opacity)),
        fg: pick(ui.fg, on_surface),
        dim: pick(ui.dim, palette.get(Role::OnSurfaceVariant)),
        highlight: pick(ui.highlight, on_surface.with_alpha(0.08)),
        titlebar: pick(ui.titlebar, palette.get(Role::SurfaceContainerHigh)),
        warning: pick(ui.warning, palette.get(Role::Error)),
        special: pick(ui.special, palette.get(Role::Tertiary)),
        pinned: pick(deco.pinned_active_border, palette.get(Role::Tertiary)),
        pinned_inactive: pick(deco.pinned_inactive_border, palette.get(Role::TertiaryContainer)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ink_suits_its_fill() {
        let palette = Palette::builtin();
        let role = |name: &str| ColorRef::try_from(name.to_string()).unwrap();
        assert_eq!(ink_on(role("primary"), &palette), palette.get(Role::OnPrimary));
        assert_eq!(ink_on(role("error_container"), &palette), palette.get(Role::OnErrorContainer));
        assert_eq!(ink_on(role("on_primary"), &palette), palette.get(Role::Primary));
        assert_eq!(ink_on(role("surface_container_high"), &palette), palette.get(Role::OnSurface));
        assert_eq!(ink_on(role("#ffffff"), &palette).0[0], 0.08);
        assert_eq!(ink_on(role("#b3261e"), &palette).0[0], 1.0);
        assert_eq!(ink_on(role("#1e1e2e"), &palette).0[0], 1.0);
        // No on-colour for it: by its lightness.
        assert_eq!(ink_on(role("outline"), &palette).0[0], 1.0);
    }

    #[test]
    fn color_refs_parse() {
        let parse = |s: &str| ColorRef::try_from(s.to_string());
        assert_eq!(parse("#ff0000").unwrap(), ColorRef::Hex(Color([1.0, 0.0, 0.0, 1.0])));
        assert_eq!(parse("ff0000").unwrap(), ColorRef::Hex(Color([1.0, 0.0, 0.0, 1.0])));
        assert_eq!(parse("primary").unwrap(), ColorRef::Role(Role::Primary, None));
        assert_eq!(parse("on_surface/0.35").unwrap(), ColorRef::Role(Role::OnSurface, Some(0.35)));
        assert!(parse("on_surface/2").is_err());
        assert!(parse("prime").is_err());
        assert!(parse("prime/0.5").is_err());
        for &role in Role::ALL {
            assert_eq!(Role::from_name(role.name()), Some(role));
        }
        assert_eq!(parse("warning/0.5").unwrap(), ColorRef::Role(Role::Warning, Some(0.5)));
    }

    #[test]
    fn warning_comes_from_the_theme() {
        use material_colors::hct::Hct;
        let hct = |c: Color| Hct::new(extract::to_rgb(c));
        for palette in [
            Palette::builtin(),
            extract::palette_from_seed(Color::from_rgb(0x3daee9), SchemeKind::TonalSpot, true, 0.0),
            extract::palette_from_seed(Color::from_rgb(0x3daee9), SchemeKind::TonalSpot, false, 0.0),
        ] {
            let (warning, error) = (hct(palette.get(Role::Warning)), hct(palette.get(Role::Error)));
            // As light as the error colour (it sits beside it on any theme), but orange.
            assert!((warning.get_tone() - error.get_tone()).abs() < 3.0, "{} vs {}", warning.get_tone(), error.get_tone());
            assert!((40.0..105.0).contains(&warning.get_hue()), "hue {}", warning.get_hue());
        }
        // Distinct from the error colour, even where the primary is as warm as it.
        let warm = extract::palette_from_seed(Color::from_rgb(0xffb4ab), SchemeKind::TonalSpot, true, 0.0);
        assert!((hct(warm.get(Role::Warning)).get_hue() - hct(warm.get(Role::Error)).get_hue()).abs() > 25.0);
        // The strong red is redder than a theme's soft error colour: more saturated.
        let error = warm.get(Role::Error);
        assert!(hct(extract::strong(error, true)).get_chroma() > hct(error).get_chroma() + 20.0);
        // A palette that brings its own keeps it.
        let given = Palette::from_fn(true, |role| (role == Role::Warning).then(|| Color::from_rgb(0x123456)));
        assert_eq!(given.get(Role::Warning), Color::from_rgb(0x123456));
    }

    #[test]
    fn overrides_beat_roles() {
        let palette = Palette::builtin();
        let mut config = Config::default();
        let colors = resolve(&palette, &config);
        assert_eq!(colors.accent, palette.get(Role::Primary));
        assert_eq!(colors.special, palette.get(Role::Tertiary));
        assert_eq!(colors.bg, palette.get(Role::SurfaceContainer).with_alpha(0.88));

        config.decoration.active_border = Some(ColorRef::Hex(Color([0.0, 1.0, 0.0, 1.0])));
        config.ui.fg = Some(ColorRef::Role(Role::Secondary, Some(0.5)));
        let colors = resolve(&palette, &config);
        assert_eq!(colors.accent, Color([0.0, 1.0, 0.0, 1.0]));
        assert_eq!(colors.fg, palette.get(Role::Secondary).with_alpha(0.5));
    }

    #[test]
    fn generation_moves_only_on_change() {
        let config = Config::default();
        let mut theme = Theme::new(Palette::builtin(), &config);
        theme.update(None, &config);
        assert_eq!(theme.generation, 1);
        let mut other = Palette::builtin();
        other.colors[Role::Primary as usize] = Color([1.0, 0.0, 0.0, 1.0]);
        theme.update(Some(other), &config);
        assert_eq!(theme.generation, 2);
        assert_eq!(theme.colors.accent, Color([1.0, 0.0, 0.0, 1.0]));
    }
}
