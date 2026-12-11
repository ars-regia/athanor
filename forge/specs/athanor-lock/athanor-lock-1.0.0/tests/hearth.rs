//! The hearth the lock draws through Sal is the wallpaper's (doc_lock_and_prompts.md, LP6):
//! pixel for pixel against `generate.py`'s `hearth_rows`, the code that renders the wallpaper
//! the image ships, at the wallpaper's shape and two sizes. How Sal crops the canvas to another
//! shape is Sal's own test (`render.rs`, `a_backdrops_canvas_covers_the_surface_centred`).

use std::path::Path;
use std::process::Command;

use athanor_lock::look;
use athanor_sal::{render_configured, Ui};
use athanor_style::sal::hearth;
use athanor_style::variant::Variant;

/// Off a disc's edge, a channel may differ by two levels: Sal mixes the palette's 8-bit colours
/// in its 8-bit pipeline, the generator the tokens' own in floating point. Measured on
/// 2026-12-09: at most one level in light and two in dark, where a shape that moved by a pixel
/// would differ by tens.
const LEVEL: u8 = 2;
/// Within a pixel of a disc's edge, the two smooth the edge each their own way.
const EDGE: u8 = 48;

/// The generator's pixels for `variant` at `width` by `height`, as RGB rows.
fn generated(variant: &str, width: u32, height: u32) -> Vec<u8> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../system/athanor-style/calmo/generate.py");
    let out = Command::new("python3")
        .arg("-B")
        .arg(script)
        .args([
            "hearth-rgb",
            variant,
            &width.to_string(),
            &height.to_string(),
        ])
        .output()
        .expect("python3 runs generate.py");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Whether pixel (x, y) of a `width` by `height` wallpaper lies within a pixel of a disc's edge.
fn on_an_edge(x: u32, y: u32, width: u32, height: u32) -> bool {
    let (w, h) = (width as f32, height as f32);
    let (cx, cy) = (hearth::CENTER[0] * w, hearth::CENTER[1] * h);
    let reach = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
        .into_iter()
        .map(|(cx2, cy2): (f32, f32)| (cx2 - cx).hypot(cy2 - cy))
        .fold(0.0, f32::max);
    let distance = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
    hearth::RADII
        .iter()
        .any(|r| (r * reach - distance).abs() <= 1.0)
}

/// The lock's hearth for `variant` drawn by Sal against the generator's, at the wallpaper's
/// shape, where neither crops.
fn matches(variant: Variant, name: &str, width: u32, height: u32) {
    let mut ui = Ui::new("hearth", look::theme(variant), false);
    let pixmap = render_configured(&mut ui, (width as f32, height as f32), 1.0)
        .expect("Sal draws the hearth");
    assert_eq!(
        (u32::from(pixmap.width()), u32::from(pixmap.height())),
        (width, height)
    );
    let drawn = pixmap.data_as_u8_slice();
    let expected = generated(name, width, height);
    let mut worst = (0u8, 0u8);
    let mut counts = ([0u32; 256], [0u32; 256]);
    let mut first = None;
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) as usize;
            let (sal, gen) = (&drawn[4 * i..4 * i + 3], &expected[3 * i..3 * i + 3]);
            let diff = sal
                .iter()
                .zip(gen)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            let edge = on_an_edge(x, y, width, height);
            let slot = if edge { &mut worst.1 } else { &mut worst.0 };
            *slot = (*slot).max(diff);
            let count = if edge { &mut counts.1 } else { &mut counts.0 };
            count[usize::from(diff)] += 1;
            let bound = if edge { EDGE } else { LEVEL };
            if diff > bound && first.is_none() {
                first = Some(format!(
                    "{name} {width}x{height} at ({x}, {y}): Sal {sal:?}, generate.py {gen:?}"
                ));
            }
        }
    }
    let spread = |count: &[u32; 256]| {
        count
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .map(|(d, n)| format!("{d}:{n}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    eprintln!(
        "{name} {width}x{height}: off the edges {} [{}], on them {} [{}]",
        worst.0,
        spread(&counts.0),
        worst.1,
        spread(&counts.1)
    );
    assert!(first.is_none(), "{}", first.unwrap_or_default());
}

#[test]
fn the_lock_draws_the_wallpapers_hearth() {
    // The wallpaper's shape, 16:9, at two sizes: Sal covers it without cropping.
    for (width, height) in [(384, 216), (640, 360)] {
        matches(Variant::Light, "light", width, height);
        matches(Variant::Dark, "dark", width, height);
    }
}

/// WCAG's relative luminance of an opaque sRGB colour.
fn luminance(c: [u8; 4]) -> f32 {
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

fn contrast(a: [u8; 4], b: [u8; 4]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `top` at its alpha over `under`, as the canvas draws it.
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

/// A hovered switch's track, as Sal draws it (`render.rs`, `mix` and `HOVER`): 5 percent of its
/// ink mixed into its fill.
fn hovered(fill: [u8; 4], ink: [u8; 4]) -> [u8; 4] {
    let channel =
        |b: u8, i: u8| (f32::from(b) + (f32::from(i) - f32::from(b)) * 0.05).round() as u8;
    [
        channel(fill[0], ink[0]),
        channel(fill[1], ink[1]),
        channel(fill[2], ink[2]),
        fill[3],
    ]
}

/// The cells of `the_switch_states_read_on_every_colour_behind_them` below criterion 14's 4.5:1,
/// and 7:1 in high contrast, on 2026-12-11, each with the least ratio it may fall to. Sal draws
/// every application's switch from the theme's stock tokens, so raising them is a decision
/// for Sal's look, not the lock's (#1504, PR 3): the list only shrinks, and a cell that comes
/// to pass must leave it.
const SHORT: &[(Variant, &str, f32)] = &[
    (Variant::Light, "knob off track off", 1.28),
    (Variant::Light, "knob off track off hovered", 1.16),
    (Variant::Light, "outline off on the ground", 1.00),
    (Variant::Light, "track on on the ground", 3.27),
    (Variant::Dark, "knob off track off", 1.52),
    (Variant::Dark, "knob off track off hovered", 1.35),
    (Variant::Dark, "outline off on the ground", 1.03),
    (Variant::Dark, "track on on the ground", 2.01),
    (Variant::LightHc, "knob on track on", 5.90),
    (Variant::LightHc, "knob on track on hovered", 5.31),
    (Variant::LightHc, "knob off track off", 4.84),
    (Variant::LightHc, "knob off track off hovered", 4.39),
    (Variant::LightHc, "outline off on the ground", 4.64),
    (Variant::LightHc, "track on on the ground", 5.16),
    (Variant::DarkHc, "knob on track on", 5.90),
    (Variant::DarkHc, "knob on track on hovered", 5.31),
    (Variant::DarkHc, "knob off track off", 4.51),
    (Variant::DarkHc, "knob off track off hovered", 3.99),
    (Variant::DarkHc, "outline off on the ground", 4.70),
    (Variant::DarkHc, "track on on the ground", 3.08),
];

/// The accessibility menu's switches in every state, on every colour the hearth shows behind
/// them, since the card is not filled (`look::theme`): the knob on its track, off and on,
/// hovered or not, and the off track's outline and the on track against the ground. The off
/// track's fill is the ground's own colour by design, its outline the boundary, so it is not a
/// cell. Criterion 14 of #1504's PR 3 asks 4.5:1, and 7:1 in high contrast.
#[test]
fn the_switch_states_read_on_every_colour_behind_them() {
    let mut table = String::new();
    let mut wrong = Vec::new();
    for variant in [
        Variant::Light,
        Variant::Dark,
        Variant::LightHc,
        Variant::DarkHc,
    ] {
        let least = if variant.is_high_contrast() { 7.0 } else { 4.5 };
        let t = look::theme(variant);
        let grounds = look::behind_text(variant);
        let on_ground = |c: [u8; 4]| {
            grounds
                .iter()
                .map(|g| contrast(over(c, g.0), g.0))
                .fold(f32::INFINITY, f32::min)
        };
        let (accent, surface) = (t.accent.0, t.surface.0);
        let cells = [
            ("knob on track on", contrast(t.on_accent.0, accent)),
            (
                "knob on track on hovered",
                contrast(t.on_accent.0, hovered(accent, t.on_accent.0)),
            ),
            ("knob off track off", contrast(t.border.0, surface)),
            (
                "knob off track off hovered",
                contrast(t.border.0, hovered(surface, t.text.0)),
            ),
            ("outline off on the ground", on_ground(t.border.0)),
            ("track on on the ground", on_ground(accent)),
        ];
        for (cell, ratio) in cells {
            table.push_str(&format!("{variant:?}\t{cell}\t{ratio:.3}\n"));
            let listed = SHORT
                .iter()
                .find(|(v, c, _)| *v == variant && *c == cell)
                .map(|(_, _, floor)| *floor);
            match listed {
                None if ratio < least => {
                    wrong.push(format!("{variant:?} {cell}: {ratio:.3}, unlisted"))
                }
                Some(_) if ratio >= least => {
                    wrong.push(format!("{variant:?} {cell}: {ratio:.3} passes, unlist it"))
                }
                Some(floor) if ratio < floor => {
                    wrong.push(format!("{variant:?} {cell}: {ratio:.3} under {floor}"))
                }
                _ => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n{table}", wrong.join("\n"));
}
