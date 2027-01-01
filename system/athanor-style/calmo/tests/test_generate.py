import hashlib
import json
import re
import struct
import sys
import tempfile
import unittest
import xml.dom.minidom
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import generate
import tokens as tk

# Properties GTK4 does not implement; the old stylesheet used every one of them.
WEB_ONLY = ("backdrop-filter", "!important", ":root", "var(--", "transform:", "cursor:")


class CssTest(unittest.TestCase):
    def setUp(self):
        self.tokens = tk.load()

    def test_every_variant_defines_every_colour_the_rules_use(self):
        for variant in tk.VARIANTS:
            text = generate.css(self.tokens, variant)
            defined = set(re.findall(r"@define-color (ath_\w+)", text))
            used = set(re.findall(r"@(ath_\w+)", text.split("\n\n", 1)[1]))
            self.assertEqual(used - defined, set(), variant)

    def test_no_placeholder_survives(self):
        self.assertNotIn("$", generate.css(self.tokens, "light"))

    def test_no_web_only_construct(self):
        text = generate.css(self.tokens, "dark")
        for construct in WEB_ONLY:
            self.assertNotIn(construct, text)

    def test_no_animation(self):
        text = generate.css(self.tokens, "light")
        self.assertNotRegex(text, r"\b(transition|animation)[a-z-]*\s*:")

    def test_the_accent_is_the_factory_accent(self):
        light = generate.css(self.tokens, "light")
        dark = generate.css(self.tokens, "dark")
        self.assertIn("@define-color ath_acc #9141ac;", light)
        self.assertIn("@define-color ath_acc_fg #9141ac;", light)
        self.assertIn("@define-color ath_acc_ink #ffffff;", light)
        self.assertIn("@define-color ath_bg1 #edeff8;", light)
        self.assertIn("@define-color ath_acc #9141ac;", dark)
        self.assertIn("@define-color ath_acc_fg #a555c1;", dark)
        self.assertIn("@define-color ath_acc_ink #ffffff;", dark)
        self.assertIn("@define-color ath_bg1 #101323;", dark)

    def test_only_the_focused_widget_draws_the_focus_ring(self):
        # GTK4 sets :focus-visible on every ancestor of the focus widget too: a bare
        # :focus-visible rule rings each container around a password entry at once.
        text = generate.css(self.tokens, "light")
        selectors = re.findall(r"^([^{}\n]*:focus-visible[^{}\n]*)\{", text, re.M)
        self.assertTrue(selectors)
        for selector in selectors:
            self.assertIn(":focus:focus-visible", selector)

    def test_the_ring_is_three_pixels_wide_in_high_contrast(self):
        ring = "    outline: {}px solid @ath_acc_fg;\n    outline-offset: 2px;"
        for variant in ("light", "dark"):
            self.assertEqual(generate.css(self.tokens, variant).count(ring.format(2)), 2)
            self.assertEqual(generate.css(self.tokens, f"{variant}-hc").count(ring.format(3)), 2)

    def test_the_ring_of_the_launcher_and_the_greeter_goes_round_the_field(self):
        text = generate.css(self.tokens, "light")
        self.assertIn("entry.launcher-query:focus-within,\n", text)
        self.assertIn(".greeter-field:focus-within {\n    outline: 2px solid", text)
        self.assertIn("entry.launcher-query > text:focus:focus-visible,\n", text)
        self.assertIn(".greeter-field > text:focus:focus-visible {\n    outline: none;", text)
        field = text[text.index(".greeter-field {") :]
        self.assertNotIn("outline", field[: field.index("}")])

    def test_the_dock_rules_read_the_dock_tokens(self):
        text = generate.css(self.tokens, "light")
        self.assertIn(".dock-island {\n    padding: 4px;", text)
        self.assertIn(".edge-bottom .dock-island {\n    margin: 14px 18px 6px;", text)
        self.assertIn(".edge-left .dock-island {\n    margin: 24px 14px 24px 6px;", text)
        self.assertIn(".edge-right .dock-island {\n    margin: 24px 6px 24px 14px;", text)
        self.assertIn("button.bar-button {\n    min-height: 32px;\n    min-width: 32px;", text)

    def test_the_dock_tokens_become_rust_constants(self):
        rust = generate.dock_rs(self.tokens)
        self.assertIn("pub const PADDING: i32 = 4;", rust)
        self.assertIn("pub const BUTTON: i32 = 32;", rust)
        self.assertIn("pub const MARGIN_ALONG_SIDE: i32 = 24;", rust)
        self.assertIn("pub const RADIUS: i32 = 10;", rust)
        broken = dict(self.tokens, dock={"padding": 4.5})
        with self.assertRaises(ValueError):
            generate.dock_rs(broken)

    def test_a_shadow_level_reaches_the_stylesheet_and_the_toolkit(self):
        near, far = self.tokens["shadow"]["float"]
        text = generate.css(self.tokens, "light")
        self.assertIn("box-shadow: 0 2px 6px @ath_shadow_near, 0 24px 60px @ath_shadow_float;", text)
        self.assertEqual(text.count("box-shadow: 0 1px 2px @ath_shadow_near, 0 6px 18px @ath_shadow_panel;"), 4)
        level = [near, {**far, "blur": 77}]
        changed = {**self.tokens, "shadow": {**self.tokens["shadow"], "float": level}}
        self.assertIn("0 24px 77px @ath_shadow_float;", generate.css(changed, "light"))
        self.assertIn("blur: 77.0,", generate.sal_rs(changed))
        self.assertNotIn("blur: 77.0,", generate.sal_rs(self.tokens))
        for broken in ([near], [near, {**far, "blur": -1}]):
            with self.assertRaises(ValueError):
                generate.css({**self.tokens, "shadow": {"float": broken}}, "light")

    def test_translucent_colours_keep_their_alpha(self):
        self.assertRegex(generate.css(self.tokens, "light"), r"@define-color ath_d1 rgba\(\d+, \d+, \d+, 0\.5\);")


class SalTest(unittest.TestCase):
    """The toolkit's theme (doc_visual_language.md VL10)."""

    def setUp(self):
        self.tokens = tk.load()
        self.rust = generate.sal_rs(self.tokens)

    def test_the_tint_is_derived_from_the_factory_accent(self):
        sal = tk.sal(self.tokens)
        # #9141ac in HSL: hue 285.2, saturation 44.9 %.
        self.assertEqual((sal["accent"]["hue"], sal["accent"]["saturation"]), (285, 45))
        self.assertEqual(self.tokens["accent"]["hue"], 231, "the GTK shell keeps its tint")

    def test_the_factory_accent_is_the_toolkits_acc(self):
        self.assertIn("pub const LIGHT: Palette = Palette {\n    acc: [145, 65, 172, 255],", self.rust)

    def test_every_table_becomes_a_module(self):
        for table in ("font", "radius", "size", "space", "motion", "material"):
            self.assertIn(f"pub mod {table} {{", self.rust)
        self.assertIn("pub const DOCK: f32 = 22.0;", self.rust)
        self.assertIn("pub const TITLE_1: Step = Step { scale: 1.81, weight: 800 };", self.rust)
        self.assertIn("pub const NORMAL: Duration = Duration::from_millis(200);", self.rust)
        self.assertIn("pub const CURVE: [f32; 4] = [0.25, 0.46, 0.45, 0.94];", self.rust)

    def test_the_dark_ink_is_the_tokens_not_the_factory_accents_ink(self):
        # The factory accent takes white, so the dark palette's acc_ink is no dark ink.
        self.assertIn("pub const DARK_INK: [u8; 4] = [32, 13, 38, 255];", self.rust)

    def test_every_variant_is_a_palette(self):
        for variant in tk.VARIANTS:
            self.assertIn(f"pub const {variant.upper().replace('-', '_')}: Palette", self.rust)

    def test_a_duration_that_is_not_whole_milliseconds_is_refused(self):
        tokens = {**self.tokens, "sal": {**self.tokens["sal"],
                                         "motion": {**self.tokens["sal"]["motion"], "fast": 0.1}}}
        with self.assertRaises(ValueError):
            generate.sal_rs(tokens)

    def test_the_gtk_stylesheets_do_not_read_the_toolkits_tables(self):
        themed = tk.sal(self.tokens)
        for variant in tk.VARIANTS:
            self.assertEqual(generate.css(self.tokens, variant), generate.css(
                {**self.tokens, "sal": {}}, variant), variant)
            self.assertNotEqual(tk.colors(themed, variant), tk.colors(self.tokens, variant), variant)


class CosmicTest(unittest.TestCase):
    def test_inputs_are_the_five_builder_keys_per_mode(self):
        inputs = json.loads(generate.cosmic_inputs(tk.load()))
        self.assertEqual(set(inputs), {"light", "dark"})
        for mode in inputs.values():
            self.assertEqual(set(mode), {"accent", "bg_color", "primary_container_bg", "neutral_tint", "text_tint"})
            self.assertTrue(all(len(v) == 3 and all(0 <= c <= 1 for c in v) for v in mode.values()))

    def test_the_window_background_is_bg1(self):
        # Not surf2: with surf2 COSMIC's window and container backgrounds came out identical.
        self.assertEqual(generate.COSMIC_INPUTS["bg_color"], "bg1")
        tokens = tk.load()
        inputs = json.loads(generate.cosmic_inputs(tokens))
        for mode, values in inputs.items():
            expected = [round(c, 6) for c in tk.colors(tokens, mode)["bg1"][:3]]
            self.assertEqual(values["bg_color"], expected, mode)

    def test_the_accent_is_the_factory_preset(self):
        # VL4: the image's default COSMIC theme is purple, not the indigo `[accent]` tints the shell with.
        tokens = tk.load()
        factory = tk.presets(tokens)[tokens["sal"]["accent"]["factory"]]
        inputs = json.loads(generate.cosmic_inputs(tokens))
        for mode, values in inputs.items():
            self.assertEqual(values["accent"], list(factory[:3]), mode)

    def test_background_points_at_the_shipped_wallpaper(self):
        self.assertIn('Path("/usr/share/backgrounds/athanor/hearth-light.png")', generate.cosmic_background()["all"])


class IconsTest(unittest.TestCase):
    def test_four_well_formed_symbolic_icons(self):
        files = generate.icons()
        self.assertEqual(sorted(files), ["athanor-mark-symbolic.svg", "athanor-seal-attention-symbolic.svg",
                                         "athanor-seal-blocked-symbolic.svg", "athanor-seal-verified-symbolic.svg"])
        for text in files.values():
            xml.dom.minidom.parseString(text)

    def test_icons_are_fill_only(self):
        # GTK recolours symbolic icons by forcing `fill`; a stroked path would be filled in.
        for text in generate.icons().values():
            self.assertNotIn("stroke", text)

    def test_each_state_has_its_own_class_and_its_own_shape(self):
        files = generate.icons()
        badges = {}
        for state, css_class in (("verified", "success"), ("attention", "warning"), ("blocked", "error")):
            text = files[f"athanor-seal-{state}-symbolic.svg"]
            self.assertEqual(re.findall(r'class="(\w+)"', text), [css_class])
            badges[state] = re.search(r'class="\w+"[^>]* d="([^"]+)"', text).group(1)
        self.assertEqual(len(set(badges.values())), 3)

    def test_the_mark_alone_has_no_badge(self):
        self.assertNotIn("class=", generate.icons()["athanor-mark-symbolic.svg"])


class WallpaperTest(unittest.TestCase):
    def setUp(self):
        self.tokens = tk.load()

    def decode(self, data):
        self.assertEqual(data[:8], b"\x89PNG\r\n\x1a\n")
        width, height = struct.unpack(">II", data[16:24])
        idat = data[data.index(b"IDAT") + 4:data.index(b"IEND") - 8]
        raw = zlib.decompress(idat)
        stride = width * 3 + 1
        return width, height, [raw[y * stride + 1:(y + 1) * stride] for y in range(height)]

    def test_size_and_determinism(self):
        first = generate.wallpaper(self.tokens, "light", 64, 36)
        self.assertEqual(first, generate.wallpaper(self.tokens, "light", 64, 36))
        width, height, rows = self.decode(first)
        self.assertEqual((width, height, len(rows)), (64, 36, 36))

    def test_the_discs_rise_from_the_bottom_right(self):
        _, _, rows = self.decode(generate.wallpaper(self.tokens, "light", 160, 90))
        top_left, bottom_right = rows[0][0:3], rows[89][-3:]
        self.assertNotEqual(top_left, bottom_right)
        # Light variant with factory purple tint: green drops under the discs, and red stays above green.
        self.assertLess(bottom_right[1], top_left[1])
        self.assertGreater(top_left[0], top_left[1])

    def test_light_and_dark_differ(self):
        self.assertNotEqual(generate.wallpaper(self.tokens, "light", 32, 18), generate.wallpaper(self.tokens, "dark", 32, 18))

    def test_block_fill_matches_the_exact_render_within_one_level(self):
        rows = list(generate.hearth_rows(self.tokens, "dark", 96, 54))
        exact = list(generate.hearth_rows(self.tokens, "dark", 96, 54, block=1))
        worst = max(abs(a - b) for fast, slow in zip(rows, exact) for a, b in zip(fast, slow))
        self.assertLessEqual(worst, 1)


class CheckTest(unittest.TestCase):
    def test_check_reports_drift_and_a_stale_cosmic_stamp(self):
        tokens = tk.load()
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for name, text in generate.generated_files(tokens).items():
                (out / name).parent.mkdir(parents=True, exist_ok=True)
                (out / name).write_text(text, encoding="utf-8")
            (out / "cosmic").mkdir()
            (out / "cosmic" / "STAMP").write_text(hashlib.sha256(generate.cosmic_inputs(tokens).encode()).hexdigest() + "\n")
            self.assertEqual(generate.check(tokens, out), [])

            (out / "css" / "calmo-light.css").write_text("edited by hand")
            (out / "cosmic" / "STAMP").write_text("0" * 64 + "\n")
            problems = generate.check(tokens, out)
            self.assertEqual(len(problems), 2)
            self.assertTrue(problems[0].startswith("css/calmo-light.css"))
            self.assertTrue(problems[1].startswith("cosmic/"))


if __name__ == "__main__":
    unittest.main()
