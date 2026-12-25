//! Theme palettes and saturation/color-blind-safe resolution.
//! Port of ThemeViewModel.Palettes + ApplyPalette's color logic.

use crate::color::{adjust_saturation, contrast_ratio, wcag_relative_luminance, Rgba};
use serde::Serialize;

pub const THEME_MODES: [&str; 7] = [
    "Dark",
    "Light",
    "Green",
    "Amber",
    "Blue",
    "Monochrome",
    "High Contrast",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Palette {
    pub bg: Rgba,
    pub bg_panel: Rgba,
    pub bg_elevated: Rgba,
    pub bg_hover: Rgba,
    pub border: Rgba,
    pub border_subtle: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
    pub danger_hover: Rgba,
    pub danger_muted: Rgba,
}

impl Palette {
    pub fn surfaces(&self) -> [(&'static str, Rgba); 3] {
        [
            ("Bg", self.bg),
            ("BgPanel", self.bg_panel),
            ("BgElevated", self.bg_elevated),
        ]
    }

}

type ColorAccessor = fn(&Palette) -> Rgba;

const TEXT_COLOR_NAMES: [(&str, ColorAccessor); 6] = [
    ("TextPrimary", |p| p.text_primary),
    ("TextSecondary", |p| p.text_secondary),
    ("TextTertiary", |p| p.text_tertiary),
    ("Success", |p| p.success),
    ("Warning", |p| p.warning),
    ("Danger", |p| p.danger),
];

fn hex(s: &str) -> Rgba {
    Rgba::from_hex(s).expect("hardcoded palette color must be valid")
}

/// Base palette for a family, before saturation and color-blind-safe alerts.
pub fn base_palette(mode: &str) -> Option<Palette> {
    let p = match mode {
        "Dark" => Palette {
            bg: hex("#17171A"),
            bg_panel: hex("#1E1E22"),
            bg_elevated: hex("#26262B"),
            bg_hover: hex("#303038"),
            border: hex("#33333A"),
            border_subtle: hex("#26262B"),
            text_primary: hex("#F2F2F3"),
            text_secondary: hex("#A7A7AE"),
            text_tertiary: hex("#8E8E95"),
            success: hex("#3DD68C"),
            warning: hex("#F5B942"),
            danger: hex("#F15A6F"),
            danger_hover: hex("#FF6E82"),
            danger_muted: hex("#3D2530"),
        },
        "Light" => Palette {
            bg: hex("#F5F5F7"),
            bg_panel: hex("#FFFFFF"),
            bg_elevated: hex("#ECECEF"),
            bg_hover: hex("#E2E2E7"),
            border: hex("#D6D6DC"),
            border_subtle: hex("#E8E8EC"),
            text_primary: hex("#1A1A1D"),
            text_secondary: hex("#55555D"),
            text_tertiary: hex("#696971"),
            success: hex("#167942"),
            warning: hex("#925F08"),
            danger: hex("#C9273F"),
            danger_hover: hex("#C22D44"),
            danger_muted: hex("#FBE3E7"),
        },
        "Green" => Palette {
            bg: hex("#050B06"),
            bg_panel: hex("#0A140B"),
            bg_elevated: hex("#10200F"),
            bg_hover: hex("#173016"),
            border: hex("#1E3A1C"),
            border_subtle: hex("#122414"),
            text_primary: hex("#B8FFB0"),
            text_secondary: hex("#6FCB63"),
            text_tertiary: hex("#44973F"),
            success: hex("#7CFF6E"),
            warning: hex("#D9FF3D"),
            danger: hex("#FF5C4D"),
            danger_hover: hex("#FF7A6C"),
            danger_muted: hex("#331A14"),
        },
        "Amber" => Palette {
            bg: hex("#0B0704"),
            bg_panel: hex("#150E08"),
            bg_elevated: hex("#211610"),
            bg_hover: hex("#2E1E14"),
            border: hex("#3C2A18"),
            border_subtle: hex("#1C130C"),
            text_primary: hex("#FFD9A0"),
            text_secondary: hex("#D89B4E"),
            text_tertiary: hex("#AB7939"),
            success: hex("#8CFF6E"),
            warning: hex("#FFC93D"),
            danger: hex("#FF5C4D"),
            danger_hover: hex("#FF7A6C"),
            danger_muted: hex("#331A14"),
        },
        "Blue" => Palette {
            bg: hex("#0A0E17"),
            bg_panel: hex("#101725"),
            bg_elevated: hex("#182233"),
            bg_hover: hex("#212E42"),
            border: hex("#2A3A54"),
            border_subtle: hex("#162032"),
            text_primary: hex("#D6E7FF"),
            text_secondary: hex("#8FA9CC"),
            text_tertiary: hex("#768CAA"),
            success: hex("#3DD68C"),
            warning: hex("#F5B942"),
            danger: hex("#F0546A"),
            danger_hover: hex("#FF6E82"),
            danger_muted: hex("#2A1E30"),
        },
        "Monochrome" => Palette {
            bg: hex("#141414"),
            bg_panel: hex("#1B1B1B"),
            bg_elevated: hex("#242424"),
            bg_hover: hex("#2E2E2E"),
            border: hex("#383838"),
            border_subtle: hex("#242424"),
            text_primary: hex("#F2F2F2"),
            text_secondary: hex("#9E9E9E"),
            text_tertiary: hex("#8C8C8C"),
            success: hex("#C6C6C6"),
            warning: hex("#DCDCDC"),
            danger: hex("#EAEAEA"),
            danger_hover: hex("#FFFFFF"),
            danger_muted: hex("#3A3A3A"),
        },
        "High Contrast" => Palette {
            bg: hex("#000000"),
            bg_panel: hex("#0A0A0A"),
            bg_elevated: hex("#141414"),
            bg_hover: hex("#232323"),
            border: hex("#8A8A8A"),
            border_subtle: hex("#4A4A4A"),
            text_primary: hex("#FFFFFF"),
            text_secondary: hex("#E6E6E6"),
            text_tertiary: hex("#C0C0C0"),
            success: hex("#4AFF7A"),
            warning: hex("#FFE24A"),
            danger: hex("#FF5C5C"),
            danger_hover: hex("#FF8080"),
            danger_muted: hex("#4A1414"),
        },
        _ => return None,
    };
    Some(p)
}

fn adj(c: Rgba, saturation: f64) -> Rgba {
    adjust_saturation(c, saturation)
}

/// Applies saturation, then optionally the color-blind-safe Okabe-Ito alert triple
/// (chosen from the WCAG luminance of the saturation-adjusted background).
pub fn resolve_palette(mode: &str, saturation: f64, color_blind_safe_alerts: bool) -> Option<Palette> {
    let base = base_palette(mode)?;
    let mut p = Palette {
        bg: adj(base.bg, saturation),
        bg_panel: adj(base.bg_panel, saturation),
        bg_elevated: adj(base.bg_elevated, saturation),
        bg_hover: adj(base.bg_hover, saturation),
        border: adj(base.border, saturation),
        border_subtle: adj(base.border_subtle, saturation),
        text_primary: adj(base.text_primary, saturation),
        text_secondary: adj(base.text_secondary, saturation),
        text_tertiary: adj(base.text_tertiary, saturation),
        success: adj(base.success, saturation),
        warning: adj(base.warning, saturation),
        danger: adj(base.danger, saturation),
        danger_hover: adj(base.danger_hover, saturation),
        danger_muted: adj(base.danger_muted, saturation),
    };

    if color_blind_safe_alerts {
        let on_light = wcag_relative_luminance(p.bg) > 0.179;
        if on_light {
            p.success = Rgba::rgb(0x00, 0x6C, 0xA8);
            p.warning = Rgba::rgb(0x8D, 0x61, 0x00);
            p.danger = Rgba::rgb(0x7A, 0x2A, 0x00);
            p.danger_hover = Rgba::rgb(0x5C, 0x20, 0x00);
            p.danger_muted = Rgba::rgba(0x7A, 0x2A, 0x00, 0x30);
        } else {
            p.success = Rgba::rgb(0x00, 0x95, 0xE8);
            p.warning = Rgba::rgb(0xF0, 0xE4, 0x42);
            p.danger = Rgba::rgb(0xE6, 0x9F, 0x00);
            p.danger_hover = Rgba::rgb(0xFF, 0xB6, 0x33);
            p.danger_muted = Rgba::rgba(0xE6, 0x9F, 0x00, 0x46);
        }
    }
    Some(p)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContrastFailure {
    pub foreground: String,
    pub background: String,
    pub ratio: f64,
}

/// Checks every text/status foreground against the three surfaces at WCAG AA (4.5:1).
pub fn validate_palette(p: &Palette) -> Vec<ContrastFailure> {
    let mut failures = Vec::new();
    for (fg_name, fg) in TEXT_COLOR_NAMES {
        let fg_color = fg(p);
        for (bg_name, bg) in p.surfaces() {
            let ratio = contrast_ratio(fg_color, bg);
            if ratio < 4.5 {
                failures.push(ContrastFailure {
                    foreground: fg_name.to_string(),
                    background: bg_name.to_string(),
                    ratio,
                });
            }
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_resolves() {
        for mode in THEME_MODES {
            assert!(base_palette(mode).is_some(), "missing palette for {mode}");
            assert!(resolve_palette(mode, 1.0, false).is_some());
        }
        assert!(base_palette("Not A Theme").is_none());
        assert!(resolve_palette("Not A Theme", 1.0, false).is_none());
    }

    #[test]
    fn saturation_one_is_identity() {
        for mode in THEME_MODES {
            let base = base_palette(mode).unwrap();
            let resolved = resolve_palette(mode, 1.0, false).unwrap();
            assert_eq!(base, resolved);
        }
    }

    #[test]
    fn every_family_meets_wcag_aa_for_text_colors() {
        for mode in THEME_MODES {
            let p = resolve_palette(mode, 1.0, false).unwrap();
            let failures = validate_palette(&p);
            assert!(failures.is_empty(), "{mode} contrast failures: {failures:?}");
        }
    }

    #[test]
    fn color_blind_safe_sets_meet_wcag_aa() {
        for mode in THEME_MODES {
            let p = resolve_palette(mode, 1.0, true).unwrap();
            let failures = validate_palette(&p);
            assert!(
                failures.is_empty(),
                "{mode} color-blind contrast failures: {failures:?}"
            );
            // Color-blind status colors are deliberately not saturation-adjusted
            if mode == "Light" {
                assert_eq!(p.success, Rgba::rgb(0x00, 0x6C, 0xA8), "{mode} should use light-surface set");
            } else {
                assert_eq!(p.success, Rgba::rgb(0x00, 0x95, 0xE8), "{mode} should use dark-surface set");
            }
        }
        // Light family selects the light-surface set
        let light = resolve_palette("Light", 1.0, true).unwrap();
        assert_eq!(light.success, Rgba::rgb(0x00, 0x6C, 0xA8));
        assert_eq!(light.warning, Rgba::rgb(0x8D, 0x61, 0x00));
    }

    #[test]
    fn color_blind_safe_danger_muted_keeps_alpha() {
        let dark = resolve_palette("Dark", 1.0, true).unwrap();
        assert_eq!(dark.danger_muted.a, 0x46);
        let light = resolve_palette("Light", 1.0, true).unwrap();
        assert_eq!(light.danger_muted.a, 0x30);
    }

    #[test]
    fn zero_saturation_produces_grays_for_chromatic_colors() {
        let p = resolve_palette("Dark", 0.0, false).unwrap();
        // TextPrimary is near-white (achromatic already); Accent-like colors become equal channels.
        assert_eq!(p.text_primary.r, p.text_primary.g);
        assert_eq!(p.text_primary.g, p.text_primary.b);
        assert_eq!(p.success.r, p.success.g);
        assert_eq!(p.success.g, p.success.b);
    }
}
