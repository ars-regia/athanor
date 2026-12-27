//! A switch, a check box, a radio and an output of an arrangement hold WCAG 2.2's 3:1 for a control (1.4.11) in every state, in
//! Calmo's four variants and with every accent preset in the light and dark ones (#1890, #1909,
//! #1927, maintainer decision, 2026-12-11: a switch is a control, not a text). The colours are
//! the ones Sal draws them in, `Theme::switch_colours`, `Theme::check_colours` and
//! `Theme::radio_colours`, on the themes the shell's surfaces build from Calmo's palette, and a
//! check box and a radio also on Sal's default theme.

use athanor_sal::{Rgba, Theme};
use athanor_style::appearance::{contrast, Accent, Appearance, Rgb};
use athanor_style::sal::{self, Palette};

/// WCAG 2.2's least contrast for a user interface component (1.4.11), in every variant: Calmo's
/// check asks 3:1 of a control in the four variants, high contrast included, and 4.5:1 only of
/// text (`docs/architecture/doc_visual_language.md#vl11`,
/// `system/athanor-style/calmo/contrast.py#THRESHOLD`).
const LEAST: f64 = 3.0;
/// WCAG 2.2's least contrast for text (1.4.3), which a label is.
const TEXT: f64 = 4.5;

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

/// Calmo's four variants, and each accent preset in the light and dark ones.
fn appearances() -> Vec<(String, Appearance)> {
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
    appearances
}

#[test]
fn every_state_of_a_switch_holds_three_to_one_on_every_ground() {
    let appearances = appearances();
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

/// The least of `cells`.
fn least(cells: impl Iterator<Item = f64>) -> f64 {
    cells.fold(f64::INFINITY, f64::min)
}

#[test]
fn every_state_of_a_check_box_holds_three_to_one_on_every_ground() {
    // The shell's themes on `surf`, under the bar's popovers and their tray menus, and `surf2`,
    // under Settings' lists; and Sal's default theme, which the polkit agent and the gallery
    // draw with, on its window, its islands and its lists.
    let mut cases = Vec::new();
    for (name, appearance) in appearances() {
        let p = sal::palette(&appearance);
        cases.push((name, themes(&p), vec![p.surf, p.surf2]));
    }
    let t = Theme::default();
    let defaults = vec![t.background.0, t.island.0, t.view.0];
    cases.push(("Sal default".to_owned(), vec![t], defaults));
    let mut table = String::new();
    let mut wrong = Vec::new();
    for (name, themes, grounds) in &cases {
        let on_ground = |c: Rgba| least(grounds.iter().map(|&g| ratio(c.0, g)));
        let state = |active, hovered| themes.iter().map(move |t| t.check_colours(active, hovered));
        let outline = |active| least(state(active, false).map(|c| on_ground(c.outline)));
        let cells = [
            (
                "tick on box on",
                least(state(true, false).map(|c| ratio(c.tick.0, c.fill.0))),
            ),
            (
                "tick on box on hovered",
                least(state(true, true).map(|c| ratio(c.tick.0, c.fill.0))),
            ),
            ("outline off on the ground", outline(false)),
            ("outline on on the ground", outline(true)),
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

#[test]
fn every_state_of_a_radio_holds_three_to_one_on_every_ground() {
    // A radio sits in the bar's pages and the control center on `surf`, in the bar's popovers on
    // `chip`, in the greeter's session menu, and in the gallery on Sal's default theme (#1927):
    // the shell's themes are measured on a switch's grounds and `chip`. Its ring is held on the
    // ground around it and on its own disc, the dot on the disc; a high-contrast variant holds
    // them at 4.5:1, as #1927 asks.
    let mut cases = Vec::new();
    for (name, appearance) in appearances() {
        let p = sal::palette(&appearance);
        let mut grounds = grounds(&p, appearance.high_contrast);
        grounds.push(p.chip);
        let floor = if appearance.high_contrast {
            TEXT
        } else {
            LEAST
        };
        cases.push((name, themes(&p), grounds, floor));
    }
    let t = Theme::default();
    let defaults = vec![t.background.0, t.island.0, t.view.0];
    cases.push(("Sal default".to_owned(), vec![t], defaults, LEAST));
    let mut table = String::new();
    let mut wrong = Vec::new();
    for (name, themes, grounds, floor) in &cases {
        let on_ground = |c: Rgba| least(grounds.iter().map(|&g| ratio(c.0, g)));
        let state = |active, hovered| themes.iter().map(move |t| t.radio_colours(active, hovered));
        let cells = [
            (
                "ring off on the ground",
                least(state(false, false).map(|c| on_ground(c.outline))),
            ),
            (
                "ring on on the ground",
                least(state(true, false).map(|c| on_ground(c.outline))),
            ),
            (
                "ring off on the disc",
                least(state(false, false).map(|c| ratio(c.outline.0, c.fill.0))),
            ),
            (
                "ring off on the disc hovered",
                least(state(false, true).map(|c| ratio(c.outline.0, c.fill.0))),
            ),
            (
                "dot on the disc",
                least(state(true, false).map(|c| ratio(c.tick.0, c.fill.0))),
            ),
            (
                "dot on the disc hovered",
                least(state(true, true).map(|c| ratio(c.tick.0, c.fill.0))),
            ),
        ];
        for (cell, measured) in cells {
            table.push_str(&format!("{name}\t{cell}\t{measured:.2}\n"));
            if measured < *floor {
                wrong.push(format!("{name} {cell}: {measured:.2} under {floor}"));
            }
        }
    }
    eprintln!("{table}");
    assert!(wrong.is_empty(), "{}\n{table}", wrong.join("\n"));
}

#[test]
fn every_output_of_an_arrangement_and_its_ring_hold_three_to_one_on_every_ground() {
    // As a check box's grounds: the shell's themes on `surf` and `surf2`, under Settings'
    // window and lists where the Displays page draws the arrangement, with the focus ring in
    // `acc_fg` as the shell's surfaces set it; and Sal's default theme, which the gallery draws
    // with, its ring in its own focus colour (doc_settings.md SL7). The label is text, held at
    // 4.5:1 (1.4.3) selected or not: Calmo's on-accent ink on its accent stands at 4.36:1 in
    // Dark, so the selected output is not filled in the accent.
    let mut cases = Vec::new();
    for (name, appearance) in appearances() {
        let p = sal::palette(&appearance);
        let mut themes = themes(&p);
        for theme in &mut themes {
            theme.focus = Rgba(p.acc_fg);
        }
        cases.push((name, themes, vec![p.surf, p.surf2]));
    }
    let t = Theme::default();
    let defaults = vec![t.background.0, t.island.0, t.view.0];
    cases.push(("Sal default".to_owned(), vec![t], defaults));
    let mut table = String::new();
    let mut wrong = Vec::new();
    for (name, themes, grounds) in &cases {
        let on_ground = |c: Rgba| least(grounds.iter().map(|&g| ratio(c.0, g)));
        let state = |selected| themes.iter().map(move |t| t.output_colours(selected));
        let cells = [
            (
                "outline on the ground",
                LEAST,
                least(state(false).map(|c| on_ground(c.outline))),
            ),
            (
                "outline selected on the ground",
                LEAST,
                least(state(true).map(|c| on_ground(c.outline))),
            ),
            (
                "label on the fill",
                TEXT,
                least(state(false).map(|c| ratio(c.label.0, c.fill.0))),
            ),
            (
                "label selected on the fill",
                TEXT,
                least(state(true).map(|c| ratio(c.label.0, c.fill.0))),
            ),
            (
                "focus ring on the ground",
                LEAST,
                least(themes.iter().map(|t| on_ground(t.focus))),
            ),
        ];
        for (cell, floor, measured) in cells {
            table.push_str(&format!("{name}\t{cell}\t{measured:.2}\n"));
            if measured < floor {
                wrong.push(format!("{name} {cell}: {measured:.2} under {floor}"));
            }
        }
    }
    eprintln!("{table}");
    assert!(wrong.is_empty(), "{}\n{table}", wrong.join("\n"));
}

/// `ink` mixed into `base` by `part`, as Sal's renderer tints a tile (`src/render.rs#mix`).
fn tinted(base: Rgba, ink: Rgba, part: f32) -> [u8; 4] {
    let channel = |b: u8, i: u8| (f32::from(b) * (1.0 - part) + f32::from(i) * part).round() as u8;
    [
        channel(base.0[0], ink.0[0]),
        channel(base.0[1], ink.0[1]),
        channel(base.0[2], ink.0[2]),
        255,
    ]
}

#[test]
fn every_selection_mark_of_a_grid_holds_three_to_one_on_every_ground() {
    // The ring of a selected tile is drawn in the text colour (doc_settings.md SL8), on the
    // tile's own fill: the view's sheet, tinted with the accent when selected (0.15, SELECTED in
    // `src/render.rs`) and toward the text under the pointer (0.05, HOVER). A swatch's own colour
    // is asked nothing: its name is announced, not drawn.
    let mut cases = Vec::new();
    for (name, appearance) in appearances() {
        let p = sal::palette(&appearance);
        // The tile sits on the list's sheet, `view`: the surfaces Settings' lists and the
        // bar's pages are drawn on.
        let mut themes = themes(&p);
        let mut on_sheets = Vec::new();
        for sheet in [p.surf, p.surf2] {
            for theme in &themes {
                let mut theme = theme.clone();
                theme.view = Rgba(sheet);
                on_sheets.push(theme);
            }
        }
        themes.clear();
        cases.push((name, on_sheets));
    }
    cases.push(("Sal default".to_owned(), vec![Theme::default()]));
    let mut table = String::new();
    let mut wrong = Vec::new();
    for (name, themes) in &cases {
        let grounds = |t: &Theme| {
            let selected = tinted(t.view, t.accent, 0.15);
            let hovered = tinted(Rgba(selected), t.text, 0.05);
            [t.view.0, selected, hovered]
        };
        let measured = least(
            themes
                .iter()
                .flat_map(|t| grounds(t).map(|g| ratio(t.text.0, g))),
        );
        table.push_str(&format!("{name}\tring on the tile\t{measured:.2}\n"));
        if measured < LEAST {
            wrong.push(format!("{name}: {measured:.2} under {LEAST}"));
        }
    }
    eprintln!("{table}");
    assert!(wrong.is_empty(), "{}\n{table}", wrong.join("\n"));
}
