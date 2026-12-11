//! A switch holds WCAG 2.2's 3:1 for a control (1.4.11) in every state, in Calmo's four
//! variants and with every accent preset in the light and dark ones (#1890, maintainer decision,
//! 2026-12-11: a switch is a control, not a text). The colours are the ones Sal draws a switch
//! in, `Theme::switch_colours`, on the themes the shell's surfaces build from Calmo's palette.

use athanor_sal::{Rgba, Theme};
use athanor_style::appearance::{contrast, Accent, Appearance, Rgb};
use athanor_style::sal::{self, Palette};

/// WCAG 2.2's least contrast for a user interface component (1.4.11).
const LEAST: f64 = 3.0;

fn ratio(a: [u8; 4], b: [u8; 4]) -> f64 {
    let rgb = |[red, green, blue, _]: [u8; 4]| Rgb { red, green, blue };
    contrast(rgb(a), rgb(b))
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

/// Every colour Sal draws behind a switch: `surf`, under the bar's popovers, the control center
/// and Settings' window, `surf2`, under Settings' lists, and the lock's hearth, its gradient's
/// two ends and each disc over either, or in high contrast its flat `bg1`.
fn grounds(p: &Palette, high_contrast: bool) -> Vec<[u8; 4]> {
    let mut grounds = vec![p.surf, p.surf2, p.bg1];
    if !high_contrast {
        grounds.push(p.bg2);
        for disc in [p.d1, p.d2, p.d3, p.d4] {
            grounds.extend([over(disc, p.bg1), over(disc, p.bg2)]);
        }
    }
    grounds
}

/// The themes the shell draws switches with: the off track in `surf2` (Settings, the lock),
/// `surf` (the bar's pages, the control center) or `chip` (the bar's popovers), and the on
/// track in `acc` (Settings, the lock) or `acc_fg` (the bar, the control center).
fn themes(p: &Palette) -> Vec<Theme> {
    let mut themes = Vec::new();
    for surface in [p.surf, p.surf2, p.chip] {
        for accent in [p.acc, p.acc_fg] {
            let mut theme = Theme::default();
            theme.surface = Rgba(surface);
            theme.text = Rgba(p.ink);
            theme.accent = Rgba(accent);
            theme.on_accent = Rgba(p.acc_ink);
            theme.border = Rgba(p.line);
            themes.push(theme);
        }
    }
    themes
}

#[test]
fn every_state_of_a_switch_holds_three_to_one_on_every_ground() {
    let mut appearances = Vec::new();
    for (name, dark, high_contrast) in [
        ("Light", false, false),
        ("Dark", true, false),
        ("LightHc", false, true),
        ("DarkHc", true, true),
    ] {
        let appearance = Appearance {
            dark,
            high_contrast,
            ..Appearance::default()
        };
        appearances.push((name.to_owned(), appearance));
    }
    for accent in Accent::ALL {
        for (name, dark) in [("Light", false), ("Dark", true)] {
            let appearance = Appearance {
                dark,
                accent,
                ..Appearance::default()
            };
            appearances.push((format!("{name} {}", accent.name()), appearance));
        }
    }
    let mut table = String::new();
    let mut wrong = Vec::new();
    for (name, appearance) in &appearances {
        let p = &sal::palette(appearance);
        let grounds = grounds(p, appearance.high_contrast);
        let on_ground = |c: Rgba| {
            grounds
                .iter()
                .map(|&g| ratio(c.0, g))
                .fold(f64::INFINITY, f64::min)
        };
        let least = |cells: &mut dyn Iterator<Item = f64>| cells.fold(f64::INFINITY, f64::min);
        let themes = themes(p);
        let state = |active, hovered| {
            themes
                .iter()
                .map(move |t| t.switch_colours(active, hovered))
        };
        let cells = [
            (
                "knob on track on",
                least(&mut state(true, false).map(|c| ratio(c.knob.0, c.track.0))),
            ),
            (
                "knob on track on hovered",
                least(&mut state(true, true).map(|c| ratio(c.knob.0, c.track.0))),
            ),
            (
                "knob off track off",
                least(&mut state(false, false).map(|c| ratio(c.knob.0, c.track.0))),
            ),
            (
                "knob off track off hovered",
                least(&mut state(false, true).map(|c| ratio(c.knob.0, c.track.0))),
            ),
            (
                "outline off on the ground",
                least(&mut state(false, false).map(|c| on_ground(c.outline))),
            ),
            (
                "outline on on the ground",
                least(&mut state(true, false).map(|c| on_ground(c.outline))),
            ),
        ];
        for (cell, measured) in cells {
            table.push_str(&format!("{name}\t{cell}\t{measured:.2}\n"));
            if measured < LEAST {
                wrong.push(format!("{name} {cell}: {measured:.2} under {LEAST}"));
            }
        }
    }
    eprintln!("{table}");
    assert!(wrong.is_empty(), "{}\n{table}", wrong.join("\n"));
}
