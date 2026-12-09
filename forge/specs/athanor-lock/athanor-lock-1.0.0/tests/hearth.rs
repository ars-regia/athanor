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
