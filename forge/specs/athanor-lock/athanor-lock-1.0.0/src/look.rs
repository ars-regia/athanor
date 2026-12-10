//! How the lock looks (doc_lock_and_prompts.md, LP6, LP14): one of Calmo's four variants, read
//! from the user's appearance once at start, always with the factory accent, so a trusted
//! surface never changes with a preference an application can read; and the hearth under it,
//! drawn by Sal from Calmo's numbers (`generate.py`'s `hearth_rows`), or the variant's flat
//! background in high contrast, where nothing decorative stands behind the text.

use athanor_sal::{Backdrop, Rgba, Symbolic, Theme};
use athanor_style::appearance::Appearance;
use athanor_style::sal::{self, hearth, Palette};
use athanor_style::variant::Variant;

/// The user's variant, read once: dark or light, and high contrast. The accent is not read.
pub fn variant() -> Variant {
    Appearance::read().variant()
}

/// Calmo's colours for `variant`, with the factory accent.
pub fn palette(variant: Variant) -> Palette {
    sal::palette(&Appearance {
        dark: variant.is_dark(),
        high_contrast: variant.is_high_contrast(),
        ..Appearance::default()
    })
}

/// The lock's theme for `variant`: Calmo's ink on the variant's background, the hearth under
/// the widgets outside high contrast.
pub fn theme(variant: Variant) -> Theme {
    let p = palette(variant);
    let mut theme = Theme::default();
    theme.background = Rgba(p.bg1);
    theme.surface = Rgba(p.surf2);
    theme.view = Rgba(p.surf2);
    theme.text = Rgba(p.ink);
    theme.accent = Rgba(p.acc);
    theme.on_accent = Rgba(p.acc_ink);
    theme.border = Rgba(p.line);
    theme.focus = Rgba(p.acc_fg);
    theme.warning = Rgba(p.bad);
    // The island only centres the card (`card::add_card`): nothing of it is drawn.
    theme.island = Rgba([0, 0, 0, 0]);
    theme.island_border = 0.0;
    theme.backdrop = backdrop(variant);
    theme
}

/// The hearth for `variant`, `None` in high contrast.
pub fn backdrop(variant: Variant) -> Option<Backdrop> {
    if variant.is_high_contrast() {
        return None;
    }
    let p = palette(variant);
    let colours = [p.d1, p.d2, p.d3, p.d4];
    Some(Backdrop {
        aspect: hearth::ASPECT,
        gradient: [Rgba(p.bg1), Rgba(p.bg2)],
        angle: hearth::GRADIENT_ANGLE,
        center: hearth::CENTER,
        // The largest first, as `hearth_rows` composites them.
        discs: hearth::RADII
            .into_iter()
            .zip(colours.map(Rgba))
            .rev()
            .collect(),
    })
}

/// The colours the seal's symbolic icon is drawn in on `variant`.
pub fn symbolic(variant: Variant) -> Symbolic {
    let p = palette(variant);
    Symbolic {
        ink: Rgba(p.ink),
        success: Rgba(p.ok),
        warning: Rgba(p.warn),
        error: Rgba(p.bad),
    }
}

/// Every colour the hearth or the flat background shows under the lock's text on `variant`.
pub fn behind_text(variant: Variant) -> Vec<Rgba> {
    let p = palette(variant);
    if variant.is_high_contrast() {
        vec![Rgba(p.bg1)]
    } else {
        // A disc's colour is drawn over the gradient at its alpha: what shows is the mix.
        let mut shown = vec![Rgba(p.bg1), Rgba(p.bg2)];
        for disc in [p.d1, p.d2, p.d3, p.d4] {
            for under in [p.bg1, p.bg2] {
                shown.push(Rgba(over(disc, under)));
            }
        }
        shown
    }
}

/// `top` at its alpha over the opaque `under`.
fn over(top: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    let a = f32::from(top[3]) / 255.0;
    let mix = |t: u8, u: u8| (f32::from(t) * a + f32::from(u) * (1.0 - a)).round() as u8;
    [
        mix(top[0], under[0]),
        mix(top[1], under[1]),
        mix(top[2], under[2]),
        255,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_style::appearance::Accent;

    const VARIANTS: [Variant; 4] = [
        Variant::Light,
        Variant::Dark,
        Variant::LightHc,
        Variant::DarkHc,
    ];

    /// WCAG's relative luminance of an opaque sRGB colour.
    fn luminance(c: Rgba) -> f32 {
        let linear = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.0[0]) + 0.7152 * linear(c.0[1]) + 0.0722 * linear(c.0[2])
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn the_accent_the_user_chose_never_reaches_the_lock() {
        for variant in VARIANTS {
            let chosen = Appearance {
                dark: variant.is_dark(),
                high_contrast: variant.is_high_contrast(),
                accent: Accent::Green,
                ..Appearance::default()
            };
            // High contrast has one accent, whatever the user chose: there the test shows only
            // that the lock's is the factory's.
            if !variant.is_high_contrast() {
                assert_ne!(
                    sal::palette(&chosen).acc,
                    palette(variant).acc,
                    "{variant:?}"
                );
            }
            let factory = sal::palette(&Appearance {
                accent: Appearance::default().accent,
                ..chosen
            });
            assert_eq!(theme(variant).accent, Rgba(factory.acc), "{variant:?}");
        }
    }

    #[test]
    fn high_contrast_shows_no_hearth() {
        assert!(backdrop(Variant::Light).is_some());
        assert!(backdrop(Variant::Dark).is_some());
        assert_eq!(backdrop(Variant::LightHc), None);
        assert_eq!(backdrop(Variant::DarkHc), None);
    }

    #[test]
    fn the_discs_are_drawn_largest_first() {
        let discs = backdrop(Variant::Light).expect("a hearth").discs;
        assert_eq!(discs.len(), 4);
        assert!(
            discs.windows(2).all(|pair| pair[0].0 > pair[1].0),
            "{discs:?}"
        );
    }

    /// The text drawn straight on the background, the time, the date, the name and the notice,
    /// reads at 4.5:1 against every colour the hearth shows, and at 7:1 in high contrast.
    #[test]
    fn the_text_reads_on_every_colour_behind_it() {
        for variant in VARIANTS {
            let least = if variant.is_high_contrast() { 7.0 } else { 4.5 };
            let ink = theme(variant).text;
            for behind in behind_text(variant) {
                let ratio = contrast(ink, behind);
                assert!(
                    ratio >= least,
                    "{variant:?}: {ink:?} on {behind:?} is {ratio:.2}:1"
                );
            }
        }
    }

    /// The controls of PR 3, in every state: the chip and the menu's button carry the text on
    /// the button's fill, 4.5:1 and 7:1 in high contrast, as every text; a switch's knob, on,
    /// stands out of its track at the 3:1 of a control's parts, which high contrast does not
    /// raise (WCAG 1.4.11; LP6, AX9).
    #[test]
    fn the_controls_read_in_every_state() {
        for variant in VARIANTS {
            let hc = variant.is_high_contrast();
            let t = theme(variant);
            let least = if hc { 7.0 } else { 4.5 };
            let button = contrast(t.text, t.surface);
            assert!(
                button >= least,
                "{variant:?}: a button's text is {button:.2}:1"
            );
            let on = contrast(t.on_accent, t.accent);
            assert!(on >= 3.0, "{variant:?}: a switch's knob on is {on:.2}:1");
        }
    }
}
