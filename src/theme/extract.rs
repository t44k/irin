//! Palettes generated with Material Color Utilities: a seed color picked from an image (or
//! given), expanded into a dynamic scheme.

use std::path::Path;

use anyhow::Context;
use material_colors::color::Rgb;
use material_colors::dynamic_color::{DynamicScheme, SpecVersion, dynamic_scheme::Platform};
use material_colors::hct::Hct;
use material_colors::scheme::Scheme;
use material_colors::scheme::variant::{
    SchemeContent, SchemeExpressive, SchemeFidelity, SchemeFruitSalad, SchemeMonochrome, SchemeNeutral,
    SchemeRainbow, SchemeTonalSpot, SchemeVibrant,
};

use super::{Palette, Role, SchemeKind};
use crate::config::Color;

/// Images are scaled down to fit this square before quantizing, as MCU recommends.
const SAMPLE: u32 = 128;

/// The color a theme would be built around, picked from the image at `path`.
pub fn seed_from_image(path: &Path) -> anyhow::Result<Color> {
    let image = image::open(path).with_context(|| format!("reading {}", path.display()))?;
    // Nearest-neighbour sampling keeps the image's own colors (no blending between them) and
    // gives exactly the palette noctalia generated from the same wallpaper.
    let small = image.resize(SAMPLE, SAMPLE, image::imageops::FilterType::Nearest).to_rgba8();
    seed_from_rgba(small.as_raw()).context("the image has no opaque pixels")
}

/// The seed of straight RGBA8 pixels; transparent ones are skipped.
pub fn seed_from_rgba(rgba: &[u8]) -> Option<Color> {
    let pixels: Vec<Rgb> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] == 255)
        .map(|p| Rgb::new(p[0], p[1], p[2]))
        .collect();
    if pixels.is_empty() {
        return None;
    }
    Some(from_rgb(material_colors::image::extract_color(&pixels)))
}

/// The full role palette around `seed`.
pub fn palette_from_seed(seed: Color, kind: SchemeKind, dark: bool, contrast: f64) -> Palette {
    let hct = Hct::new(to_rgb(seed));
    let contrast = Some(contrast.clamp(-1.0, 1.0));
    // Spec 2021 on phone: what noctalia (and most wallpaper theming) generates.
    let (spec, platform) = (SpecVersion::Spec2021, Platform::Phone);
    let dynamic: DynamicScheme = match kind {
        SchemeKind::TonalSpot => SchemeTonalSpot::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Vibrant => SchemeVibrant::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Expressive => SchemeExpressive::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Content => SchemeContent::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Fidelity => SchemeFidelity::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Neutral => SchemeNeutral::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Monochrome => SchemeMonochrome::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::Rainbow => SchemeRainbow::with_spec(hct, dark, contrast, spec, platform).scheme,
        SchemeKind::FruitSalad => SchemeFruitSalad::with_spec(hct, dark, contrast, spec, platform).scheme,
    };
    let s = Scheme::from(dynamic);
    Palette::from_fn(dark, |role| {
        let rgb = match role {
            Role::Primary => s.primary,
            Role::OnPrimary => s.on_primary,
            Role::PrimaryContainer => s.primary_container,
            Role::OnPrimaryContainer => s.on_primary_container,
            Role::Secondary => s.secondary,
            Role::OnSecondary => s.on_secondary,
            Role::SecondaryContainer => s.secondary_container,
            Role::OnSecondaryContainer => s.on_secondary_container,
            Role::Tertiary => s.tertiary,
            Role::OnTertiary => s.on_tertiary,
            Role::TertiaryContainer => s.tertiary_container,
            Role::OnTertiaryContainer => s.on_tertiary_container,
            Role::Error => s.error,
            Role::OnError => s.on_error,
            Role::ErrorContainer => s.error_container,
            Role::OnErrorContainer => s.on_error_container,
            Role::Background => s.background,
            Role::OnBackground => s.on_background,
            Role::Surface => s.surface,
            Role::OnSurface => s.on_surface,
            Role::SurfaceVariant => s.surface_variant,
            Role::OnSurfaceVariant => s.on_surface_variant,
            Role::SurfaceDim => s.surface_dim,
            Role::SurfaceBright => s.surface_bright,
            Role::SurfaceContainerLowest => s.surface_container_lowest,
            Role::SurfaceContainerLow => s.surface_container_low,
            Role::SurfaceContainer => s.surface_container,
            Role::SurfaceContainerHigh => s.surface_container_high,
            Role::SurfaceContainerHighest => s.surface_container_highest,
            Role::Outline => s.outline,
            Role::OutlineVariant => s.outline_variant,
            Role::Shadow => s.shadow,
            Role::Scrim => s.scrim,
            Role::InverseSurface => s.inverse_surface,
            Role::InverseOnSurface => s.inverse_on_surface,
            Role::InversePrimary => s.inverse_primary,
            Role::Warning => return None,
        };
        Some(from_rgb(rgb))
    })
}

/// The theme's warning colour (Material's recipe for a custom colour): amber, its hue drawn a
/// little toward the primary, at the error colour's tone and chroma, so it sits beside the error
/// colour on any theme, light or dark.
pub fn warning_from(error: Color, primary: Color) -> Color {
    let amber = material_colors::blend::harmonize(Rgb::new(0xff, 0xb3, 0x00), to_rgb(primary));
    let error = Hct::new(to_rgb(error));
    let hct = Hct::from(Hct::new(amber).get_hue(), error.get_chroma().max(48.0), error.get_tone());
    from_rgb(Rgb::from(hct))
}

/// `color` stronger: its own hue, as saturated as it gets, a mid tone (a little lighter on a
/// dark theme) so it stands out from the soft roles beside it on either.
pub fn strong(color: Color, dark: bool) -> Color {
    let hct = Hct::new(to_rgb(color));
    from_rgb(Rgb::from(Hct::from(hct.get_hue(), hct.get_chroma().max(80.0), if dark { 62.0 } else { 45.0 })))
}

pub(super) fn to_rgb(color: Color) -> Rgb {
    let [r, g, b, _] = color.0.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    Rgb::new(r, g, b)
}

fn from_rgb(rgb: Rgb) -> Color {
    Color::from_rgb((u32::from(rgb.red) << 16) | (u32::from(rgb.green) << 8) | u32::from(rgb.blue))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_red_image_seeds_a_red_theme() {
        // Mostly red with some grey: the seed is the red, and so is the primary's hue.
        let mut rgba = Vec::new();
        for i in 0..64 * 64 {
            let px: [u8; 4] = if i % 5 == 0 { [120, 120, 120, 255] } else { [200, 30, 40, 255] };
            rgba.extend_from_slice(&px);
        }
        let seed = seed_from_rgba(&rgba).unwrap();
        assert!(seed.0[0] > seed.0[1] && seed.0[0] > seed.0[2], "{seed:?}");
        let palette = palette_from_seed(seed, SchemeKind::TonalSpot, true, 0.0);
        let primary = palette.get(Role::Primary).0;
        assert!(primary[0] > primary[1] && primary[0] > primary[2], "{primary:?}");
        // Dark scheme: dark surfaces, light text.
        assert!(palette.get(Role::Surface).0[0] < 0.2);
        assert!(palette.get(Role::OnSurface).0[0] > 0.8);
        // Deterministic: the same pixels give the same palette.
        assert_eq!(palette, palette_from_seed(seed_from_rgba(&rgba).unwrap(), SchemeKind::TonalSpot, true, 0.0));
        assert!(seed_from_rgba(&[0, 0, 0, 0]).is_none());
    }

    /// Against the wallpaper noctalia was themed from (primary #ffb4ab, surface #1a1110).
    #[test]
    #[ignore = "needs the user's wallpaper"]
    fn golden_wallpaper() {
        let home = std::env::var("HOME").unwrap();
        let path = Path::new(&home).join("Pictures/wallpapers/uwp5111021.jpeg");
        let seed = seed_from_image(&path).unwrap();
        let palette = palette_from_seed(seed, SchemeKind::TonalSpot, true, 0.0);
        println!(
            "seed {} primary {} surface {} secondary {} tertiary {}",
            seed.to_hex(),
            palette.get(Role::Primary).to_hex(),
            palette.get(Role::Surface).to_hex(),
            palette.get(Role::Secondary).to_hex(),
            palette.get(Role::Tertiary).to_hex()
        );
        assert_eq!(palette.get(Role::Primary).to_hex(), "#ffb4ab");
        assert_eq!(palette.get(Role::Secondary).to_hex(), "#e7bdb8");
        assert_eq!(palette.get(Role::Surface).to_hex(), "#1a1110");
    }
}

