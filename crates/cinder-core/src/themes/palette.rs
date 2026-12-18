//! Palette themes: derive every colour from Discord's own.
//!
//! A palette theme gives a **tint** (the main background colour it wants) and
//! an **accent** (replacing Discord's blurple). Each of Phoenix's 752 colours is
//! then transformed:
//!
//! - **neutrals** (greys, near-black, near-white) take the tint's hue and
//!   saturation; background-like ones (dark greys in a dark theme) also shift
//!   lightness towards the tint, while text-like ones keep their lightness so
//!   text stays readable;
//! - **brand** colours (Discord's blurple family) take the accent's hue and
//!   saturation, keeping their relative lightness (hover/pressed shades stay
//!   distinct);
//! - everything else (red/green/yellow status colours, links, ...) is kept.
//!
//! Alpha is always kept. Colours are `0xRRGGBBAA`, as Phoenix stores them.

/// Discord's brand blurple (`background-brand` in Dark): the reference the
/// accent is measured against.
const BRAND_REF: u32 = 0x5865_f2ff;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Wanted main background colour (replaces `background-base-lower`).
    pub tint: Option<u32>,
    /// Replaces Discord's blurple.
    pub accent: Option<u32>,
    /// 0..1: how strongly neutrals follow the tint.
    pub strength: f32,
}

pub const DEFAULT_STRENGTH: f32 = 0.85;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Hsl {
    h: f32, // 0..1
    s: f32,
    l: f32,
}

fn channels(v: u32) -> (f32, f32, f32, u8) {
    let c = |shift: u32| ((v >> shift) & 0xff) as f32 / 255.0;
    (c(24), c(16), c(8), (v & 0xff) as u8)
}

fn pack(r: f32, g: f32, b: f32, a: u8) -> u32 {
    let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    (q(r) << 24) | (q(g) << 16) | (q(b) << 8) | a as u32
}

fn to_hsl(r: f32, g: f32, b: f32) -> Hsl {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d <= f32::EPSILON {
        return Hsl { h: 0.0, s: 0.0, l };
    }
    let s = if l < 0.5 {
        d / (max + min)
    } else {
        d / (2.0 - max - min)
    };
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } / 6.0;
    Hsl { h, s, l }
}

fn from_hsl(c: Hsl) -> (f32, f32, f32) {
    if c.s <= f32::EPSILON {
        return (c.l, c.l, c.l);
    }
    let q = if c.l < 0.5 {
        c.l * (1.0 + c.s)
    } else {
        c.l + c.s - c.l * c.s
    };
    let p = 2.0 * c.l - q;
    let hue = |mut t: f32| {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue(c.h + 1.0 / 3.0), hue(c.h), hue(c.h - 1.0 / 3.0))
}

fn hsl_of(v: u32) -> Hsl {
    let (r, g, b, _) = channels(v);
    to_hsl(r, g, b)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn is_brand(c: Hsl) -> bool {
    // Blurple family: hue ~220°-250°, clearly saturated, not near black/white.
    (0.61..=0.70).contains(&c.h) && c.s >= 0.45 && (0.25..=0.9).contains(&c.l)
}

fn is_neutral(c: Hsl) -> bool {
    c.s < 0.2 || c.l < 0.08 || c.l > 0.95
}

/// Transform one colour. `reference_bg` is the Phoenix theme's own main
/// background (its original `background-base-lower`); `dark` is its mode.
pub fn transform(orig: u32, reference_bg: u32, dark: bool, p: &Palette) -> u32 {
    let (r, g, b, a) = channels(orig);
    let c = to_hsl(r, g, b);

    if let Some(accent) = p.accent.filter(|_| is_brand(c)) {
        let acc = hsl_of(accent);
        let brand = hsl_of(BRAND_REF);
        let out = Hsl {
            h: acc.h,
            s: (c.s * acc.s / brand.s).clamp(0.0, 1.0),
            l: (c.l + (acc.l - brand.l)).clamp(0.0, 1.0),
        };
        let (r, g, b) = from_hsl(out);
        return pack(r, g, b, a);
    }

    if let Some(tint) = p.tint.filter(|_| is_neutral(c)) {
        let t = hsl_of(tint);
        let reference = hsl_of(reference_bg);
        let k = p.strength.clamp(0.0, 1.0);
        // Work in "depth": distance from the background end of the scale
        // (lightness in a dark theme, darkness in a light one).
        let depth = |l: f32| if dark { l } else { 1.0 - l };
        let undepth = |d: f32| if dark { d } else { 1.0 - d };
        let (d, rd, td) = (depth(c.l), depth(reference.l), depth(t.l));
        // How background-like this colour is: 1 for the main background and
        // anything deeper, fading to 0 by mid-grey, where text-like colours
        // start; those keep their lightness so text stays readable.
        let w = if d <= rd {
            1.0
        } else {
            ((0.55 - d) / (0.55 - rd).max(0.01)).clamp(0.0, 1.0)
        };
        let out_d = if d <= rd && rd > 0.01 {
            // Deeper than the main background: scale, so the steps between
            // backgrounds survive instead of clamping to black/white.
            lerp(d, d * td / rd, k)
        } else {
            d + (td - rd) * k * w
        };
        let out = Hsl {
            h: t.h,
            s: lerp(c.s, t.s, k * (0.35 + 0.65 * w)).clamp(0.0, 1.0),
            l: undepth(out_d).clamp(0.0, 1.0),
        };
        let (r, g, b) = from_hsl(out);
        return pack(r, g, b, a);
    }

    orig
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(tint: u32, accent: u32) -> Palette {
        Palette {
            tint: Some(tint),
            accent: Some(accent),
            strength: 1.0,
        }
    }

    const BG: u32 = 0x3233_39ff; // Dark's background-base-lower

    #[test]
    fn hsl_roundtrip() {
        for v in [
            0x5865_f2ff_u32,
            0x2329_2dff,
            0xffff_ffff,
            0x0000_00ff,
            0xf23f_43ff,
            0x23a5_59ff,
            0x00a8_fc80,
        ] {
            let (r, g, b, a) = channels(v);
            let (r2, g2, b2) = from_hsl(to_hsl(r, g, b));
            assert_eq!(pack(r2, g2, b2, a), v, "{v:08x}");
        }
    }

    #[test]
    fn brand_takes_the_accent() {
        let accent = 0xff6b_2bff;
        let out = transform(BRAND_REF, BG, true, &p(0x2219_16ff, accent));
        assert_eq!(
            out, accent,
            "the reference brand colour becomes exactly the accent"
        );
        // A darker brand shade stays darker than the accent, with the accent's hue.
        let hover = transform(0x4752_c4ff, BG, true, &p(0x2219_16ff, accent));
        assert!((hsl_of(hover).h - hsl_of(accent).h).abs() < 0.01);
        assert!(hsl_of(hover).l < hsl_of(accent).l);
    }

    #[test]
    fn background_greys_follow_the_tint() {
        let tint = 0x0f1a_2bff; // deep navy
        let out = transform(BG, BG, true, &p(tint, 0x2ec5_ffff));
        // The reference background becomes (almost exactly) the tint.
        let (o, t) = (hsl_of(out), hsl_of(tint));
        assert!(
            (o.h - t.h).abs() < 0.01 && (o.l - t.l).abs() < 0.02,
            "{out:08x}"
        );
    }

    #[test]
    fn text_keeps_its_lightness() {
        let text = 0xdbde_e1ff;
        let out = transform(text, BG, true, &p(0x0f1a_2bff, 0x2ec5_ffff));
        assert!((hsl_of(out).l - hsl_of(text).l).abs() < 0.01);
    }

    #[test]
    fn status_colours_and_alpha_are_kept() {
        let pal = p(0x0f1a_2bff, 0x2ec5_ffff);
        for v in [0xf23f_43ff_u32, 0x23a5_59ff, 0xf0b2_32ff, 0x00a8_fcff] {
            assert_eq!(transform(v, BG, true, &pal), v, "{v:08x}");
        }
        let translucent_brand = 0x5865_f214;
        assert_eq!(transform(translucent_brand, BG, true, &pal) & 0xff, 0x14);
    }

    #[test]
    fn background_steps_keep_their_order() {
        // app frame < base-lowest < base-lower < base-low, in Dark.
        let greys = [0x2526_2aff_u32, 0x2c2d_32ff, BG, 0x3637_3eff, 0x4142_4aff];
        for tint in [0x0e0e_10ff_u32, 0x0d16_26ff, 0x2119_15ff] {
            let out: Vec<f32> = greys
                .iter()
                .map(|&g| hsl_of(transform(g, BG, true, &p(tint, 0x2ec5_ffff))).l)
                .collect();
            assert!(out.windows(2).all(|w| w[0] < w[1]), "{tint:08x}: {out:?}");
            assert!(
                out[0] > 0.0,
                "{tint:08x}: the deepest background must not clamp to black"
            );
        }
    }

    #[test]
    fn light_backgrounds_follow_the_tint() {
        let reference = 0xfbfb_fbff;
        let tint = 0xfdf2_f5ff;
        let pal = Palette {
            tint: Some(tint),
            accent: None,
            strength: 1.0,
        };
        let out = transform(reference, reference, false, &pal);
        let (o, t) = (hsl_of(out), hsl_of(tint));
        assert!(
            (o.l - t.l).abs() < 0.02 && (o.h - t.h).abs() < 0.02,
            "{out:08x}"
        );
        // Dark text in a light theme stays dark.
        let text = 0x2e30_35ff;
        assert!((hsl_of(transform(text, reference, false, &pal)).l - hsl_of(text).l).abs() < 0.01);
    }

    #[test]
    fn no_palette_parts_means_no_change() {
        let none = Palette {
            tint: None,
            accent: None,
            strength: 1.0,
        };
        assert_eq!(transform(BRAND_REF, BG, true, &none), BRAND_REF);
        assert_eq!(transform(BG, BG, true, &none), BG);
    }
}
