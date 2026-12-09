import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from toolkit_solid_check import COLOUR, premultiplied, problems, solids

TRACE = """\
[1.0] wl_output#12.name("headless-0")
[1.1]  -> wl_compositor#3.create_surface(new id wl_surface#29)
[1.4]  -> wp_viewporter#9.get_viewport(new id wp_viewport#19, wl_surface#29)
[1.5]  -> zwlr_layer_shell_v1#10.get_layer_surface(new id zwlr_layer_surface_v1#30, wl_surface#29, wl_output#12, 1, "athanor-sal-solid")
[1.2]  -> wl_compositor#3.create_region(new id wl_region#31)
[1.3]  -> wl_surface#29.set_input_region(wl_region#31)
[1.6]  -> wp_single_pixel_buffer_manager_v1#11.create_u32_rgba_buffer(new id wl_buffer#32, 1090634371, 515726330, 1318906681, 2155905152)
[2.0]  -> wp_viewport#19.set_destination(3840, 2160)
[2.1]  -> wl_surface#29.attach(wl_buffer#32, 0, 0)
""".splitlines()

OUTPUTS = {"headless-0": (3840, 2160)}


class TestToolkitSolidCheck(unittest.TestCase):
    def test_premultiplied_matches_the_rust_tests(self):
        half = 2_155_905_152
        self.assertEqual(premultiplied((255, 255, 255, 255)), (2**32 - 1,) * 4)
        self.assertEqual(
            premultiplied((255, 128, 64, 128)), (half, 1_082_179_841, 541_089_921, half)
        )

    def test_the_trace_holds_the_example_colour(self):
        self.assertEqual(solids(TRACE)["29"]["buffer"], premultiplied(COLOUR))

    def test_a_full_size_solid_passes(self):
        self.assertEqual(problems(TRACE, OUTPUTS), [])

    def test_an_input_region_with_a_rectangle_fails(self):
        at = next(i for i, line in enumerate(TRACE) if "set_input_region" in line)
        trace = [*TRACE[:at], "[1.25]  -> wl_region#31.add(0, 0, 3840, 2160)", *TRACE[at:]]
        self.assertIn("headless-0: an input region that is not empty", problems(trace, OUTPUTS))

    def test_a_region_id_used_again_is_judged_afresh(self):
        before = [
            "[0.1]  -> wl_compositor#3.create_region(new id wl_region#31)",
            "[0.2]  -> wl_region#31.add(0, 0, 1, 1)",
            "[0.3]  -> wl_region#31.destroy()",
        ]
        self.assertEqual(problems(before + TRACE, OUTPUTS), [])

    def test_a_shared_memory_buffer_fails(self):
        trace = TRACE + [
            "[2.2]  -> wl_shm_pool#4.create_buffer(new id wl_buffer#33, 0, 1, 1, 4, 0)"
        ]
        self.assertIn("a shared-memory buffer", problems(trace, OUTPUTS))

    def test_another_size_fails(self):
        self.assertIn(
            "viewport of (3840, 2160)",
            " ".join(problems(TRACE, {"headless-0": (1280, 800)})),
        )

    def test_a_surface_the_compositor_closed_fails(self):
        trace = TRACE + ["[2.3] zwlr_layer_surface_v1#30.closed()"]
        self.assertIn("headless-0: closed by the compositor", problems(trace, OUTPUTS))

    def test_a_destroyed_surface_is_not_counted(self):
        trace = TRACE + ["[2.4]  -> zwlr_layer_surface_v1#30.destroy()"]
        self.assertIn("headless-0: 0 solid surfaces", problems(trace, OUTPUTS))


if __name__ == "__main__":
    unittest.main()
