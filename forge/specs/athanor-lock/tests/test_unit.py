"""The lock's user unit (doc_lock_and_prompts.md, LP15; #1845)
(python3 -B -m unittest discover -s forge/specs/athanor-lock/tests -v).

A variable set in the user manager's environment (`systemctl --user set-environment`) reaches
every unit it starts. The lock's unit unsets those that would change what the trusted surface
shows or how it draws: athanor-i18n's catalog override, which would put a same-uid process's
text on the screen that takes the password, and Sal's renderer switches (LP15).
"""

import unittest
from pathlib import Path

UNIT = (
    Path(__file__).resolve().parents[1] / "athanor-lock-1.0.0/data/athanor-lock.service"
)
UNSET = {"ATHANOR_I18N_CATALOG", "ATHANOR_SAL_RENDERER", "ATHANOR_TOOLKIT_RENDERER"}
# What the lock, the polkit agent and the compositor start without, whatever the user manager has:
# what a program logs, and libraries it would load.
KNOWN = {
    "GCONV_PATH",
    "GIO_EXTRA_MODULES",
    "GIO_MODULE_DIR",
    "LD_AUDIT",
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "RUST_LOG",
    "WAYLAND_DEBUG",
}
SPECS = Path(__file__).resolve().parents[2]
STARTED = {
    "athanor-lock": KNOWN | {"AT_SPI_BUS_ADDRESS"},
    "athanor-polkit-agent": KNOWN | {"AT_SPI_BUS_ADDRESS"},
    "athanor-sulphur": KNOWN
    | {
        "DBUS_SYSTEM_BUS_ADDRESS",
        "GBM_BACKEND",
        "GBM_BACKENDS_PATH",
        "INTEL_SHADER_ASM_READ_PATH",
        "LIBSEAT_BACKEND",
        "MESA_LOADER_DRIVER_OVERRIDE",
        "MESA_SHADER_READ_PATH",
        "MESA_SPIRV_READ_PATH",
        "RADEON_REPLACE_SHADERS",
        "REIS_DEBUG",
        "SEATD_SOCK",
        "VK_ADD_DRIVER_FILES",
        "VK_ADD_IMPLICIT_LAYER_PATH",
        "VK_ADD_LAYER_PATH",
        "VK_DRIVER_FILES",
        "VK_ICD_FILENAMES",
        "VK_IMPLICIT_LAYER_PATH",
        "VK_INSTANCE_LAYERS",
        "VK_LAYER_PATH",
        "VK_LOADER_LAYERS_ENABLE",
        "__EGL_EXTERNAL_PLATFORM_CONFIG_DIRS",
        "__EGL_EXTERNAL_PLATFORM_CONFIG_FILENAMES",
        "__EGL_VENDOR_LIBRARY_DIRS",
        "__EGL_VENDOR_LIBRARY_FILENAMES",
    },
}


def service(text, key):
    """The value of every `key`= line of [Service], comments and other sections aside."""
    values, section = [], None
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("[") and line.endswith("]"):
            section = line
        elif section == "[Service]" and line.startswith(f"{key}="):
            values.append(line.removeprefix(f"{key}="))
    return values


def unset(text):
    """The names of the UnsetEnvironment= lines: systemd accumulates them, and an empty line
    drops those before it."""
    names = set()
    for value in service(text, "UnsetEnvironment"):
        names = names | set(value.split()) if value else set()
    return names


class LockUnit(unittest.TestCase):
    def test_the_overrides_of_the_screen_are_unset(self):
        self.assertEqual(UNSET - unset(UNIT.read_text()), set())

    def test_three_units_start_with_a_known_environment(self):
        for name, names in STARTED.items():
            with self.subTest(name):
                unit = SPECS / name / f"{name}-1.0.0/data/{name}.service"
                self.assertEqual(names - unset(unit.read_text()), set())

    def test_a_lock_that_hangs_is_ended_after_a_minute(self):
        """doc_session.md, SN6. The pings are tests/watchdog.rs' to prove."""
        self.assertEqual(service(UNIT.read_text(), "WatchdogSec"), ["60s"])

    def test_the_reader_takes_every_line_of_service_only(self):
        text = (
            "[Unit]\nUnsetEnvironment=A\n[Service]\nUnsetEnvironment=B C\n"
            "# UnsetEnvironment=D\nUnsetEnvironment=E\n"
        )
        self.assertEqual(unset(text), {"B", "C", "E"})
        self.assertEqual(unset(text + "UnsetEnvironment=\nUnsetEnvironment=F\n"), {"F"})


if __name__ == "__main__":
    unittest.main()
