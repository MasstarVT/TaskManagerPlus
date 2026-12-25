//! Color math helpers: an RGBA color type, lighten, HSL saturation adjustment,
//! relative luminance and WCAG contrast-ratio helpers used by theme palette validation.

use serde::Serialize;
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Parses "#RRGGBB" (alpha 255) or "#AARRGGBB". Invalid input returns None.
    pub fn from_hex(text: &str) -> Option<Self> {
        let s = text.trim();
        let hex = s.strip_prefix('#')?;
        match hex.len() {
            6 => Some(Self::rgb(
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
            )),
            8 => Some(Self::rgba(
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
                u8::from_str_radix(&hex[6..8], 16).ok()?,
                u8::from_str_radix(&hex[0..2], 16).ok()?,
            )),
            _ => None,
        }
    }

    /// Formats as "#RRGGBB" (or "#AARRGGBB" when alpha is not opaque).
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.a, self.r, self.g, self.b)
        }
    }
}

impl FromStr for Rgba {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_hex(s).ok_or_else(|| format!("invalid color '{s}'"))
    }
}

impl fmt::Display for Rgba {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Blends a color toward white by the given amount (0..1).
pub fn lighten(c: Rgba, amount: f64) -> Rgba {
    let l = |channel: u8| ((channel as f64 + (255.0 - channel as f64) * amount).clamp(0.0, 255.0)) as u8;
    Rgba::rgba(l(c.r), l(c.g), l(c.b), c.a)
}

/// Cheap gamma-encoded weighted average (NOT WCAG luminance).
pub fn relative_luminance(c: Rgba) -> f64 {
    (0.2126 * c.r as f64 + 0.7152 * c.g as f64 + 0.0722 * c.b as f64) / 255.0
}

fn lin(channel: u8) -> f64 {
    let v = channel as f64 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.x relative luminance (sRGB-linearized), 0..1.
pub fn wcag_relative_luminance(c: Rgba) -> f64 {
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio between two colors, in 1..21.
pub fn contrast_ratio(a: Rgba, b: Rgba) -> f64 {
    let la = wcag_relative_luminance(a);
    let lb = wcag_relative_luminance(b);
    let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

fn to_hsl(c: Rgba) -> (f64, f64, f64) {
    let r = c.r as f64 / 255.0;
    let g = c.g as f64 / 255.0;
    let b = c.b as f64 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn hue_to_rgb(p: f64, q: f64, mut t: f64) -> f64 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 1.0 / 2.0 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

fn from_hsl(h: f64, s: f64, l: f64, alpha: u8) -> Rgba {
    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        (
            hue_to_rgb(p, q, h + 1.0 / 3.0),
            hue_to_rgb(p, q, h),
            hue_to_rgb(p, q, h - 1.0 / 3.0),
        )
    };
    let c = |v: f64| (v * 255.0).round_ties_even().clamp(0.0, 255.0) as u8;
    Rgba::rgba(c(r), c(g), c(b), alpha)
}

/// Scales a color's saturation by `factor` through an HSL round-trip.
pub fn adjust_saturation(c: Rgba, factor: f64) -> Rgba {
    if factor == 1.0 {
        return c;
    }
    let (h, s, l) = to_hsl(c);
    let s = (s * factor).clamp(0.0, 1.0);
    from_hsl(h, s, l, c.a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let c = Rgba::from_hex("#3FA7FF").unwrap();
        assert_eq!(c, Rgba::rgb(0x3F, 0xA7, 0xFF));
        assert_eq!(c.to_hex(), "#3FA7FF");
        assert!(Rgba::from_hex("nope").is_none());
        assert!(Rgba::from_hex("#12345").is_none());
        let translucent = Rgba::from_hex("#46E69F00").unwrap();
        assert_eq!(translucent, Rgba::rgba(0xE6, 0x9F, 0x00, 0x46));
        assert_eq!(translucent.to_hex(), "#46E69F00");
    }

    #[test]
    fn lighten_moves_toward_white() {
        let c = Rgba::rgb(0, 100, 200);
        assert_eq!(lighten(c, 0.0), c);
        assert_eq!(lighten(c, 1.0), Rgba::rgb(255, 255, 255));
        assert_eq!(lighten(c, 0.5), Rgba::rgb(127, 177, 227));
        // channel casts truncate fractional values
        assert_eq!(lighten(Rgba::rgb(1, 1, 1), 0.18), Rgba::rgb(46, 46, 46));
    }

    #[test]
    fn luminance_variants_differ_on_midtones() {
        let black = Rgba::rgb(0, 0, 0);
        let white = Rgba::rgb(255, 255, 255);
        assert_eq!(relative_luminance(black), 0.0);
        assert!((relative_luminance(white) - 1.0).abs() < 1e-9);
        assert_eq!(wcag_relative_luminance(black), 0.0);
        assert!((wcag_relative_luminance(white) - 1.0).abs() < 1e-9);

        // 0.5 in WCAG is not the same color as 0.5 gamma-encoded
        let mid = Rgba::rgb(128, 128, 128);
        assert!(relative_luminance(mid) > 0.5);
        assert!(wcag_relative_luminance(mid) < 0.5);
    }

    #[test]
    fn contrast_ratio_extremes() {
        let black = Rgba::rgb(0, 0, 0);
        let white = Rgba::rgb(255, 255, 255);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(black, black) - 1.0).abs() < 1e-9);
        // symmetric
        assert!((contrast_ratio(white, black) - contrast_ratio(black, white)).abs() < 1e-12);
    }

    #[test]
    fn saturation_adjustment_preserves_hue_and_lightness() {
        let c = Rgba::rgb(0x3F, 0xA7, 0xFF);
        assert_eq!(adjust_saturation(c, 1.0), c);
        let grey = adjust_saturation(c, 0.0);
        assert_eq!(grey.r, grey.g);
        assert_eq!(grey.g, grey.b);
        // 2.0 clamps at full saturation, still valid and opaque
        let boosted = adjust_saturation(c, 2.0);
        assert_eq!(boosted.a, 255);
        // hue is preserved: boosted color is still blue-dominant
        assert!(boosted.b > boosted.r && boosted.b > boosted.g);
        // round-trip with saturation factor near 1 keeps channels within 1
        let near = adjust_saturation(c, 1.0 + 1e-12);
        assert_eq!(near, c);
    }

    #[test]
    fn saturation_factor_bounds_clamp() {
        let c = Rgba::rgb(100, 150, 200);
        let lowered = adjust_saturation(c, 0.5);
        let raised = adjust_saturation(c, 1.5);
        assert_ne!(lowered, c);
        assert_ne!(raised, c);
        // A fully saturated color cannot be boosted past full saturation.
        let saturated = Rgba::rgb(40, 167, 255);
        assert_eq!(adjust_saturation(saturated, 1.5), saturated);
    }
}
