import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import bar_idle

# Two reports as athanor-sulphur writes them to a file, coloured.
LOG = (
    "\x1b[2m2026-12-05T10:00:10Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mdraws\x1b[0m=12 frame times: outputs drawn\n"
    "  INFO surface=wl_surface@12 pid=Some(41) frames=\x1b[0m600 dmabuf=0 mean_ms=16.67 frame times: a client's commits\n"
    "  INFO unrelated line frames=900\n"
    "  INFO draws=1 frame times: outputs drawn\n"
    "  INFO surface=wl_surface@12 pid=Some(41) frames=10 dmabuf=0 frame times: a client's commits\n"
    "  INFO surface=wl_surface@13 pid=Some(41) frames=11 dmabuf=0 frame times: a client's commits\n"
)


class Reports(unittest.TestCase):
    def test_each_report_holds_its_commit_lines(self):
        found = bar_idle.reports(LOG)
        self.assertEqual([len(r) for r in found], [1, 2])

    def test_a_line_before_any_report_is_dropped(self):
        found = bar_idle.reports("frames=5 frame times: a client's commits\n" + LOG)
        self.assertEqual([len(r) for r in found], [1, 2])

    def test_busy_is_above_one_commit_a_second(self):
        first, second = bar_idle.reports(LOG)
        self.assertEqual(len(bar_idle.busy(first)), 1)
        self.assertEqual(
            [("wl_surface@13" in line) for line in bar_idle.busy(second)], [True]
        )


if __name__ == "__main__":
    unittest.main()
