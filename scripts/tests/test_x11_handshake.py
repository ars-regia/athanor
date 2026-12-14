"""x11_handshake.py: DISPLAY, the Xauthority entry it picks, the setup request and the reply."""

import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "devvm"))
import x11_handshake as xh  # noqa: E402


def entry(family, address, number, name, data):
    out = struct.pack(">H", family)
    for field in (address, number, name, data):
        out += struct.pack(">H", len(field)) + field
    return out


class DisplayTests(unittest.TestCase):
    def test_local_forms(self):
        for display in (":0", ":0.0", "unix:0", ":12"):
            with self.subTest(display=display):
                self.assertEqual(
                    xh.display_number(display), display.split(":")[1].split(".")[0]
                )

    def test_refuses_remote_and_empty(self):
        for display in ("", "host:0", ":", ":x"):
            with self.subTest(display=display), self.assertRaises(ValueError):
                xh.display_number(display)


class XauthTests(unittest.TestCase):
    def test_picks_the_local_entry_of_the_display(self):
        data = (
            entry(xh.FAMILY_LOCAL, b"other", b"0", xh.COOKIE, b"wronghost")
            + entry(xh.FAMILY_LOCAL, b"athanor", b"1", xh.COOKIE, b"wrongnumber")
            + entry(
                xh.FAMILY_LOCAL, b"athanor", b"0", b"XDM-AUTHORIZATION-1", b"wrongname"
            )
            + entry(xh.FAMILY_LOCAL, b"athanor", b"0", xh.COOKIE, b"right")
        )
        self.assertEqual(
            xh.cookie_for(xh.xauth_entries(data), "0", "athanor"), b"right"
        )

    def test_wild_family_and_empty_number_match(self):
        data = entry(xh.FAMILY_WILD, b"", b"", xh.COOKIE, b"wild")
        self.assertEqual(xh.cookie_for(xh.xauth_entries(data), "3", "athanor"), b"wild")

    def test_no_entry_means_no_cookie(self):
        self.assertIsNone(xh.cookie_for([], "0", "athanor"))

    def test_truncated_file_is_refused(self):
        with self.assertRaises(ValueError):
            xh.xauth_entries(entry(xh.FAMILY_LOCAL, b"a", b"0", xh.COOKIE, b"c")[:-1])


class ProtocolTests(unittest.TestCase):
    def test_request_without_cookie(self):
        self.assertEqual(xh.setup_request(None), b"l\0\x0b\0\0\0\0\0\0\0\0\0")

    def test_request_with_cookie_pads_name_and_data(self):
        request = xh.setup_request(b"\x01" * 16)
        self.assertEqual(struct.unpack_from("<HH", request, 6), (18, 16))
        self.assertEqual(request[12:30], xh.COOKIE)
        self.assertEqual(len(request), 12 + 20 + 16)

    def test_success_reply_gives_the_vendor(self):
        vendor = b"The X.Org Foundation"
        rest = struct.pack(
            "<IIIIHHBBBBBBBB4x", 0, 0, 0, 0, len(vendor), 0, 0, 0, 0, 0, 0, 0, 8, 255
        )
        rest = xh.pad(rest + vendor)
        head = struct.pack("<BBHHH", 1, 0, 11, 0, len(rest) // 4)
        self.assertEqual(xh.parse_reply(head, rest), (1, "11.0", vendor.decode()))

    def test_failed_reply_gives_the_reason(self):
        reason = b"Authorization required"
        rest = xh.pad(reason)
        head = struct.pack("<BBHHH", 0, len(reason), 11, 0, len(rest) // 4)
        self.assertEqual(xh.parse_reply(head, rest), (0, "11.0", reason.decode()))


if __name__ == "__main__":
    unittest.main()
