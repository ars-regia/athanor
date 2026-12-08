"""Unit tests of the default-apps check in scripts/verify.py (#1647)
(python3 -B -m unittest discover -s scripts/tests -v)."""

import importlib.util
import json
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "verify.py"
spec = importlib.util.spec_from_file_location("verify", SCRIPT)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)


SAMPLE_DOC = """\
7. **Default applications (2026-10-05).**

   | Use | Default | Channel | Replaces | Note |
   | --- | --- | --- | --- | --- |
   | Files | Nautilus | RPM | `cosmic-files` | |
   | Terminal | Ptyxis | RPM | `cosmic-term`, `foot` | |
   | Text editor | GNOME Text Editor | RPM | `cosmic-edit` | |
   | Images | Loupe | RPM | `imv` | |
   | Documents (PDF, EPUB) | Papers | Flatpak; `papers-thumbnailer` RPM | nothing | |
   | Video | Showtime | RPM | `mpv` | |
   | Music | Decibels | RPM | nothing | |
   | Calculator | GNOME Calculator | RPM | nothing | |
   | System monitor | GNOME System Monitor | RPM | nothing | |
   | Disks | GNOME Disks | RPM | nothing | |
   | Fonts | GNOME Font Viewer | RPM | nothing | |
   | Camera | Snapshot | RPM | nothing | |
   | Web | Firefox | Flatpak | the Firefox RPM | |
   | Applications | Bazaar, with Athanor's page | RPM built by Athanor | `cosmic-store` | |
"""

SAMPLE_SPEC = """\
Name: athanor-desktop-ui
Requires: nautilus ptyxis gnome-text-editor gnome-disk-utility firefox
Requires: loupe papers-thumbnailer showtime gstreamer1-plugin-libav decibels
Requires: gnome-calculator gnome-system-monitor gnome-font-viewer snapshot

%files
/usr/share/applications/athanor-mimeapps.list
/usr/share/xdg-terminal-exec/athanor-xdg-terminals.list

%changelog
- Ship /usr/share/applications/athanor-mimeapps.list
"""

SAMPLE_MIMEAPPS = """\
[Default Applications]
inode/directory=org.gnome.Nautilus.desktop
application/zip=org.gnome.Nautilus.desktop
image/jpeg=org.gnome.Loupe.desktop
application/epub+zip=org.gnome.Papers.desktop
text/html=org.mozilla.firefox.desktop
x-scheme-handler/http=org.mozilla.firefox.desktop
text/plain=org.gnome.TextEditor.desktop
image/png=org.gnome.Loupe.desktop
application/pdf=org.gnome.Papers.desktop
video/mp4=org.gnome.Showtime.desktop
audio/mpeg=org.gnome.Decibels.desktop
application/x-cd-image=gnome-disk-image-mounter.desktop;gnome-disk-image-writer.desktop;
font/ttf=org.gnome.font-viewer.desktop
x-scheme-handler/https=org.mozilla.firefox.desktop
"""

TERMINALS = "forge/specs/athanor-desktop-ui/SOURCES/usr/share/xdg-terminal-exec/athanor-xdg-terminals.list"
MIMEAPPS = "forge/specs/athanor-desktop-ui/SOURCES/usr/share/applications/athanor-mimeapps.list"

SAMPLE_PACKAGES = {
    "custom_packages": ["bazaar"],
    "upstream_desktop": ["xdg-terminal-exec"],
    "upstream_media": ["ffmpeg"],
}


def base_files():
    return {
        "docs/architecture/doc_software.md": SAMPLE_DOC,
        "forge/specs/athanor-desktop-ui/athanor-desktop-ui.spec": SAMPLE_SPEC,
        "forge/specs/athanor-desktop-ui/SOURCES/usr/share/applications/athanor-mimeapps.list": SAMPLE_MIMEAPPS,
        "forge/config/packages.json": json.dumps(SAMPLE_PACKAGES),
        TERMINALS: "org.gnome.Ptyxis.desktop\n",
    }


def problems(overrides=None):
    files = base_files()
    if overrides:
        files.update(overrides)
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        for path, text in files.items():
            if text is None:
                continue
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(text)
        return verify.default_apps_problems(root)


class DefaultAppsTest(unittest.TestCase):
    def test_valid_layout_passes(self):
        self.assertEqual(problems(), [])

    def test_missing_rpm_requires_fails(self):
        spec_text = SAMPLE_SPEC.replace("loupe ", "")
        found = problems({"forge/specs/athanor-desktop-ui/athanor-desktop-ui.spec": spec_text})
        self.assertEqual(len(found), 1, found)
        self.assertIn("missing Requires: loupe", found[0])

    def test_missing_mime_assignment_fails(self):
        mime_text = SAMPLE_MIMEAPPS.replace("image/png=org.gnome.Loupe.desktop\n", "")
        found = problems(
            {"forge/specs/athanor-desktop-ui/SOURCES/usr/share/applications/athanor-mimeapps.list": mime_text}
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("no line for image/png (Images: Loupe)", found[0])

    def test_unexpected_desktop_in_mimeapps_fails(self):
        mime_text = SAMPLE_MIMEAPPS + "image/webp=imv.desktop\n"
        found = problems(
            {"forge/specs/athanor-desktop-ui/SOURCES/usr/share/applications/athanor-mimeapps.list": mime_text}
        )
        self.assertEqual(len(found), 2, found)
        self.assertTrue(all("imv.desktop" in problem for problem in found), found)

    def test_replaced_package_in_packages_json_fails(self):
        pkgs = dict(SAMPLE_PACKAGES)
        pkgs["upstream_media"] = ["ffmpeg", "mpv"]
        found = problems({"forge/config/packages.json": json.dumps(pkgs)})
        self.assertEqual(len(found), 1, found)
        self.assertIn("mpv", found[0])

    def test_unmapped_doc_row_fails(self):
        doc_text = SAMPLE_DOC + "   | Mail | Geary | RPM | nothing | |\n"
        found = problems({"docs/architecture/doc_software.md": doc_text})
        self.assertEqual(len(found), 1, found)
        self.assertIn("Geary", found[0])

    def test_missing_mimeapps_in_spec_files_fails(self):
        spec_text = SAMPLE_SPEC.replace("%files\n/usr/share/applications/athanor-mimeapps.list\n", "%files\n")
        found = problems({"forge/specs/athanor-desktop-ui/athanor-desktop-ui.spec": spec_text})
        self.assertEqual(len(found), 1, found)
        self.assertIn("athanor-mimeapps.list", found[0])

    def test_missing_packages_json_fails(self):
        found = problems({"forge/config/packages.json": None})
        self.assertEqual(len(found), 1, found)
        self.assertIn("forge/config/packages.json: missing required file", found[0])

    def test_bazaar_row_without_custom_packages_fails(self):
        pkgs = {k: v for k, v in SAMPLE_PACKAGES.items() if k != "custom_packages"}
        found = problems({"forge/config/packages.json": json.dumps(pkgs)})
        self.assertEqual(len(found), 1, found)
        self.assertIn("bazaar", found[0])

    def test_a_type_opened_by_another_default_fails(self):
        found = problems({MIMEAPPS: SAMPLE_MIMEAPPS.replace(
            "image/png=org.gnome.Loupe.desktop", "image/png=org.gnome.Decibels.desktop")})
        self.assertEqual(len(found), 1, found)
        self.assertIn("image/png opens with org.gnome.Decibels.desktop, not Loupe", found[0])

    def test_a_removed_required_type_fails(self):
        found = problems({MIMEAPPS: SAMPLE_MIMEAPPS.replace("application/pdf=org.gnome.Papers.desktop\n", "")})
        self.assertEqual(len(found), 1, found)
        self.assertIn("no line for application/pdf", found[0])

    def test_the_terminal_list_names_the_terminal_row(self):
        found = problems({TERMINALS: "com.system76.CosmicTerm.desktop\n"})
        self.assertEqual(len(found), 1, found)
        self.assertIn("not org.gnome.Ptyxis.desktop", found[0])
        found = problems({TERMINALS: None})
        self.assertEqual(len(found), 1, found)
        self.assertIn("athanor-xdg-terminals.list: missing required file", found[0])

    def test_the_terminal_list_missing_from_files_fails(self):
        spec_text = SAMPLE_SPEC.replace("/usr/share/xdg-terminal-exec/athanor-xdg-terminals.list\n", "")
        found = problems({"forge/specs/athanor-desktop-ui/athanor-desktop-ui.spec": spec_text})
        self.assertEqual(len(found), 1, found)
        self.assertIn("%files does not list /usr/share/xdg-terminal-exec/athanor-xdg-terminals.list", found[0])

    def test_a_requires_of_a_row_the_doc_dropped_fails(self):
        doc_text = SAMPLE_DOC.replace("   | Camera | Snapshot | RPM | nothing | |\n", "")
        found = problems({"docs/architecture/doc_software.md": doc_text})
        self.assertEqual(len(found), 1, found)
        self.assertIn("Requires: snapshot for Snapshot, which doc_software.md no longer names", found[0])
