import re
import sys
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import cases


class CasesTest(unittest.TestCase):
    def test_the_greeter_has_the_twelve_cases_of_sh13(self):
        found = cases.surface_cases("greeter")
        self.assertEqual(len(found), 12)
        self.assertEqual(len({c.tag for c in found}), 12)
        self.assertEqual({c.scale for c in found}, {"1.0", "1.5"})
        self.assertEqual({c.variant for c in found}, {"light", "dark"})
        self.assertEqual(
            {c.locale for c in found}, {"en_US.UTF-8", "de_DE.UTF-8", "ar_EG.UTF-8"}
        )
        self.assertEqual({c.catalog for c in found}, {"-", "de.mo", "rtl.mo"})

    def test_tags_are_file_names(self):
        for case in cases.surface_cases("greeter"):
            self.assertRegex(
                case.tag, r"^greeter-(light|dark)-(1\.0|1\.5)-(en|de|rtl)$"
            )

    def test_a_gallery_has_every_page_at_both_scales_in_both_directions(self):
        for surface in cases.GALLERIES:
            found = cases.gallery_cases(surface)
            self.assertEqual(
                {(c.page, c.scale, c.direction) for c in found},
                {
                    (page, scale, direction)
                    for page in cases.GALLERY_PAGES
                    for scale in ("1.0", "1.5")
                    for direction in ("ltr", "rtl")
                },
            )
            self.assertEqual(len({c.tag for c in found}), len(found))
            for case in found:
                self.assertRegex(case.tag, rf"^{surface}-[a-z]+-(1\.0|1\.5)-(ltr|rtl)$")
        with self.assertRaises(KeyError):
            cases.gallery_cases("toolkit-chooser")

    def test_a_walk_tabs_past_the_toggles_after_its_page_and_over_its_controls(self):
        walks = dict(cases.gallery_walks())
        self.assertEqual(set(walks), set(cases.GALLERY_PAGES))
        pages = list(cases.GALLERY_PAGES)
        for i, page in enumerate(pages):
            after = 0 if page in cases.GALLERY_WALKS_FROM_A_CONTROL else len(pages) - 1 - i
            self.assertEqual(walks[page], after + cases.GALLERY_PAGES[page])
        # The menus page's walk starts on its menu's button, past the page row, wherever the
        # page stands in it.
        self.assertEqual(walks["menus"], cases.GALLERY_PAGES["menus"])

    def test_the_two_galleries_list_the_same_pages_and_every_string_has_both_languages(self):
        gallery = Path(__file__).resolve().parents[4] / "system/athanor-sal/gallery"
        pages = re.search(
            r"const PAGES: \[&str; \d+\] = \[(.*?)\];",
            (gallery / "src/main.rs").read_text(),
            re.DOTALL,
        )
        self.assertEqual(re.findall(r'"([^"]+)"', pages.group(1)), list(cases.GALLERY_PAGES))
        keys = []
        for line in (gallery / "strings.tsv").read_text().splitlines():
            self.assertEqual(len(line.split("\t")), 3, line)
            self.assertTrue(all(cell.strip() for cell in line.split("\t")), line)
            keys.append(line.split("\t")[0])
        self.assertEqual(len(set(keys)), len(keys))
        for page in cases.GALLERY_PAGES:
            self.assertIn(f"page.{page}", keys)

    def test_an_unknown_surface_is_an_error(self):
        with self.assertRaises(KeyError):
            cases.surface_cases("no-such-surface")

    def test_the_layouts_have_the_twenty_seven_cases_of_sh13(self):
        found = cases.layout_cases()
        self.assertEqual(len(found), 27)
        self.assertEqual(len({c.tag for c in found}), 27)
        self.assertEqual(len([c for c in found if c.outputs == 1]), 21)
        self.assertEqual(len([c for c in found if c.outputs == 2]), 6)

    def test_every_layout_of_sh7_runs_at_least_once(self):
        seen = {(c.preset, c.panel, c.dock) for c in cases.layout_cases()}
        self.assertEqual(len(seen), 14)
        self.assertNotIn(
            "visible", {c.dock for c in cases.layout_cases() if c.preset == "bar"}
        )

    def test_portrait_cases_are_the_factory_presets_and_float_at_the_bottom(self):
        portrait = [c for c in cases.layout_cases() if c.height > c.width]
        self.assertEqual(
            {(c.preset, c.panel, c.dock) for c in portrait},
            {
                ("float", "top", "visible"),
                ("bar", "bottom", "-"),
                ("minimal", "top", "none"),
                ("float", "bottom", "visible"),
            },
        )
        self.assertEqual({(c.outputs, c.scale) for c in portrait}, {(1, "1.0")})

    def test_layout_tags_are_file_names(self):
        for case in cases.layout_cases():
            self.assertRegex(
                case.tag,
                r"^layout-(float|bar|minimal)-(top|bottom)(-(visible|auto-hide|none))?"
                r"-[12]o-(1\.0|1\.5)-(land|port)$",
            )

    def test_the_chooser_has_the_twelve_cases_of_sh13(self):
        self.assertEqual(len(cases.surface_cases("chooser")), 12)

    def test_the_toolkit_chooser_has_the_three_texts_at_two_scales(self):
        self.assertEqual(
            [c.tag for c in cases.surface_cases("toolkit-chooser")],
            [
                "toolkit-chooser-light-1.0-en",
                "toolkit-chooser-light-1.0-de",
                "toolkit-chooser-light-1.0-rtl",
                "toolkit-chooser-light-1.5-en",
                "toolkit-chooser-light-1.5-de",
                "toolkit-chooser-light-1.5-rtl",
            ],
        )
        # The toolkit's chooser reads the GTK chooser's test catalogs.
        self.assertEqual(
            {c.catalog for c in cases.surface_cases("toolkit-chooser")},
            {c.catalog for c in cases.surface_cases("chooser")},
        )

    BAR_SCENES = (
        "bar",
        "bar-power",
        "bar-input",
        "bar-calendar",
        "bar-accessibility",
        "bar-tiling",
        "bar-popups",
        "bar-notifications",
        "bar-tray",
        "bar-network",
        "bar-bluetooth",
        "bar-audio",
        "bar-battery",
        "bar-shield",
    )

    def test_every_bar_scene_brings_twelve_cases(self):
        found = [
            case for surface in self.BAR_SCENES for case in cases.surface_cases(surface)
        ]
        self.assertEqual(len(self.BAR_SCENES), 14)
        self.assertEqual(len(found), 12 * len(self.BAR_SCENES))
        self.assertEqual(len({c.tag for c in found}), len(found))

    def test_bar_tags_are_file_names_and_name_their_scene(self):
        for surface in self.BAR_SCENES:
            for case in cases.surface_cases(surface):
                self.assertRegex(
                    case.tag, rf"^{surface}-(light|dark)-(1\.0|1\.5)-(en|de|rtl)$"
                )


    def test_br9_has_fifteen_scenes_and_180_cases(self):
        scenes = self.BAR_SCENES + ("dock",)
        found = [case for surface in scenes for case in cases.surface_cases(surface)]
        self.assertEqual(len(scenes), 15)
        self.assertEqual(len(found), 180)
        self.assertEqual(len({c.tag for c in found}), 180)

    def test_the_dock_has_the_twelve_cases_of_br9(self):
        found = cases.surface_cases("dock")
        self.assertEqual(len({c.tag for c in found}), 12)
        for case in found:
            self.assertRegex(case.tag, r"^dock-(light|dark)-(1\.0|1\.5)-(en|de|rtl)$")


def pixels(path):
    """The decompressed image data of a PNG: equal for two files of one encoder exactly
    when their size, format and pixels are equal."""
    data, pos, header, idat = path.read_bytes(), 8, b"", b""
    while pos < len(data):
        length = int.from_bytes(data[pos : pos + 4], "big")
        kind, body = data[pos + 4 : pos + 8], data[pos + 8 : pos + 8 + length]
        header = body if kind == b"IHDR" else header
        idat += body if kind == b"IDAT" else b""
        pos += 12 + length
    return header, zlib.decompress(idat)


class MinimalIsNotFloatTest(unittest.TestCase):
    """doc_shell.md, SH7: `minimal` is a thin edge-to-edge bar, `float` a floating
    rounded panel. Every minimal golden with a float twin (same knobs, outputs, scale and
    shape) must draw differently from it."""

    GOLDENS = Path(__file__).resolve().parent.parent / "golden" / "layout"

    def test_every_minimal_golden_differs_from_its_float_twin(self):
        pairs = [
            (case.tag, case.tag.replace("layout-minimal-", "layout-float-", 1))
            for case in cases.layout_cases()
            if case.preset == "minimal"
        ]
        pairs = [(a, b) for a, b in pairs if (self.GOLDENS / f"{b}.png").exists()]
        self.assertGreaterEqual(len(pairs), 6)
        for minimal, float_ in pairs:
            with self.subTest(minimal):
                self.assertTrue(
                    pixels(self.GOLDENS / f"{minimal}.png")
                    != pixels(self.GOLDENS / f"{float_}.png"),
                    f"{minimal} draws the same pixels as {float_}",
                )

    def test_the_keyboard_page_has_its_page_and_its_two_states_in_twenty_four_cases_each(self):
        for surface in (
            "settings-keyboard",
            "settings-keyboard-recording",
            "settings-keyboard-refused",
        ):
            with self.subTest(surface):
                found = cases.surface_cases(surface)
                self.assertEqual(len(found), 24, "4 variants, 2 scales, en, de and rtl")
                self.assertEqual(
                    {c.variant for c in found}, {"light", "dark", "hc-light", "hc-dark"}
                )
                for case in found:
                    self.assertRegex(
                        case.tag,
                        rf"^{surface}-(light|dark|hc-light|hc-dark)-(1\.0|1\.5)-(en|de|rtl)$",
                    )


if __name__ == "__main__":
    unittest.main()
