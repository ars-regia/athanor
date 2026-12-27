"""athanor-sulphur-session exports the user's language, region and cursor (doc_session.md SN2)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The script's step 4, from its first export to the session class, runs as it stands, with the
functions it sources; loginctl, busctl, gsettings and systemd-cat are stand-ins. systemd-cat
records the journal messages and, for the call the test adds after the exports, the environment
the import would have read.
"""

import subprocess
import tempfile
import unittest
from pathlib import Path

SOURCES = Path(__file__).resolve().parents[1] / "SOURCES"
SCRIPT = (
    SOURCES.parents[1]
    / "athanor-sulphur/athanor-sulphur-1.0.0/data/athanor-sulphur-session"
)
# Step 4's exports: from the first to the last, the session class.
FIRST_EXPORT = "export XDG_CURRENT_DESKTOP="
LAST_EXPORT = 'export XDG_SESSION_CLASS="$class"\n'
IMPORT_LIST = SOURCES / "usr/share/athanor-system-config/session-import"
ENVIRONMENT = "/usr/libexec/athanor/session-environment"
FORMATS = (
    "LC_NUMERIC",
    "LC_TIME",
    "LC_MONETARY",
    "LC_PAPER",
    "LC_ADDRESS",
    "LC_TELEPHONE",
    "LC_MEASUREMENT",
)
# Exported for the script's own children and never imported: environment.d gives the manager its own
# (doc_session.md, SN2).
NEVER_IMPORTED = {"XDG_DATA_DIRS", "GTK_IM_MODULE"}
DEFAULTS = {
    "org.gnome.system.locale region": "''",
    "org.gnome.desktop.interface cursor-size": "24",
    "org.gnome.desktop.interface cursor-theme": "'Adwaita'",
}


class SessionEnvironment(unittest.TestCase):
    def session_environment(self, languages="as 0", settings=None, lang="en_US.UTF-8"):
        """Runs the script's exports with busctl printing `languages` (None: busctl fails) and
        gsettings printing `settings` over DEFAULTS (a value None: that key fails)."""
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        work = Path(tmp.name)
        text = SCRIPT.read_text()
        self.assertIn(f". {ENVIRONMENT}\n", text)
        exports = text[text.index(FIRST_EXPORT) : text.index(LAST_EXPORT)] + LAST_EXPORT
        # Every export of the script is in the part that runs.
        self.assertEqual(text.count("\nexport "), ("\n" + exports).count("\nexport "))
        script = work / "athanor-sulphur-session"
        script.write_text(
            f"set -eu\n. {SOURCES / ENVIRONMENT.lstrip('/')}\n{exports}"
            "exec systemd-cat -t athanor-sulphur-session true\n"
        )
        stubs = work / "bin"
        stubs.mkdir()

        def stub(name, body):
            (stubs / name).write_text("#!/bin/sh\n" + body)
            (stubs / name).chmod(0o755)

        stub("loginctl", "echo user\n")
        if languages is None:
            stub("busctl", "exit 1\n")
        else:
            (work / "languages").write_text(languages + "\n")
            # FindUserById names the object; Get must read Languages on that object, and
            # both must be method calls, which --timeout bounds.
            stub(
                "busctl",
                '[ "$1 $2 $3 $4" = "--timeout=2 --system call org.freedesktop.Accounts" ] || exit 2\n'
                'case "$5 $6 $7" in\n'
                '"/org/freedesktop/Accounts org.freedesktop.Accounts FindUserById")\n'
                '    echo \'o "/org/freedesktop/Accounts/User1000"\' ;;\n'
                '"/org/freedesktop/Accounts/User1000 org.freedesktop.DBus.Properties Get")\n'
                '    [ "$8 $9 ${10}" = "ss org.freedesktop.Accounts.User Languages" ] || exit 2\n'
                f'    printf "v " && cat "{work}/languages" ;;\n'
                "*) exit 2 ;;\n"
                "esac\n",
            )
        cases = ""
        for key, value in {**DEFAULTS, **(settings or {})}.items():
            if value is None:
                cases += f'"{key}") exit 1 ;;\n'
            else:
                (work / key.replace(" ", "_")).write_text(value + "\n")
                cases += f'"{key}") cat "{work}/{key.replace(" ", "_")}" ;;\n'
        stub("gsettings", f'case "$2 $3" in\n{cases}*) exit 2 ;;\nesac\n')
        # A call with -p is a journal message; the other one is the test's.
        stub(
            "systemd-cat",
            f'if [ "$1" = -p ]; then cat >> "{work}/journal"; else env > "{work}/env"; fi\n',
        )
        self.run_env = {
            "PATH": f"{stubs}:/usr/bin:/bin",
            "LANG": lang,
            "XDG_SESSION_ID": "3",
        }
        self.work = work
        subprocess.run(["/usr/bin/bash", str(script)], env=self.run_env, check=True)
        journal = work / "journal"
        self.journal = journal.read_text() if journal.exists() else ""
        return self.recorded_environment()

    def recorded_environment(self):
        return dict(
            line.split("=", 1)
            for line in (self.work / "env").read_text().splitlines()
            if "=" in line
        )

    def test_lang_comes_from_the_first_language_and_language_from_the_list(self):
        env = self.session_environment('as 2 "it_IT.UTF-8" "en_US.UTF-8"')
        self.assertEqual(env["LANG"], "it_IT.UTF-8")
        self.assertEqual(env["LANGUAGE"], "it_IT.UTF-8:en_US.UTF-8")

    def test_one_language_sets_no_language_list(self):
        env = self.session_environment('as 1 "de_DE.UTF-8"')
        self.assertEqual(env["LANG"], "de_DE.UTF-8")
        self.assertNotIn("LANGUAGE", env)

    def test_no_language_keeps_the_system_locale(self):
        env = self.session_environment("as 0")
        self.assertEqual(env["LANG"], "en_US.UTF-8")
        self.assertNotIn("LANGUAGE", env)
        self.assertEqual(self.journal, "")

    def test_a_value_that_fails_the_check_is_logged_and_ignored(self):
        for languages in (
            'as 1 "it_IT.UTF-8;x"',
            'as 1 "it IT"',
            'as 1 "$(id)"',
            "as 1 *",
        ):
            with self.subTest(languages=languages):
                env = self.session_environment(languages)
                self.assertEqual(env["LANG"], "en_US.UTF-8")
                self.assertIn("ignoring the language", self.journal)

    def test_an_unreadable_accounts_service_is_logged_and_the_login_goes_on(self):
        env = self.session_environment(None)
        self.assertEqual(env["LANG"], "en_US.UTF-8")
        self.assertIn("cannot read the languages", self.journal)

    def test_an_answer_that_is_not_a_list_of_strings_is_logged(self):
        env = self.session_environment('s "it_IT.UTF-8"')
        self.assertEqual(env["LANG"], "en_US.UTF-8")
        self.assertIn("cannot parse the languages", self.journal)

    def test_a_region_that_differs_from_the_language_sets_the_formats(self):
        env = self.session_environment(
            'as 1 "en_US.UTF-8"', {"org.gnome.system.locale region": "'it_IT.UTF-8'"}
        )
        for name in FORMATS:
            self.assertEqual(env[name], "it_IT.UTF-8", name)

    def test_a_region_equal_to_the_language_or_empty_sets_none(self):
        for region in ("'en_US.UTF-8'", "''"):
            with self.subTest(region=region):
                env = self.session_environment(
                    'as 1 "en_US.UTF-8"', {"org.gnome.system.locale region": region}
                )
                self.assertFalse(set(FORMATS) & env.keys())

    def test_an_unreadable_or_odd_region_sets_none(self):
        for region in (None, "'it IT'", '"it\'s"'):
            with self.subTest(region=region):
                env = self.session_environment(
                    "as 0", {"org.gnome.system.locale region": region}
                )
                self.assertFalse(set(FORMATS) & env.keys())
                self.assertNotEqual(self.journal, "")

    def test_the_cursor_comes_from_the_interface_keys(self):
        env = self.session_environment(
            settings={
                "org.gnome.desktop.interface cursor-size": "48",
                "org.gnome.desktop.interface cursor-theme": "'Bibata-Modern'",
            }
        )
        self.assertEqual(env["XCURSOR_SIZE"], "48")
        self.assertEqual(env["XCURSOR_THEME"], "Bibata-Modern")

    def test_an_unreadable_cursor_is_logged_and_left_unset(self):
        env = self.session_environment(
            settings={"org.gnome.desktop.interface cursor-size": None}
        )
        self.assertNotIn("XCURSOR_SIZE", env)
        self.assertIn("cursor", self.journal)

    def test_a_cursor_size_that_is_not_a_number_is_ignored(self):
        for size in ("-1", "24.5", "uint32 24"):
            with self.subTest(size=size):
                env = self.session_environment(
                    settings={"org.gnome.desktop.interface cursor-size": size}
                )
                self.assertNotIn("XCURSOR_SIZE", env)
                self.assertIn("ignoring the cursor size", self.journal)

    def test_every_variable_the_session_exports_is_imported_or_never_imported(self):
        # Every read succeeds and differs from the login's environment, so every export runs.
        env = self.session_environment(
            'as 2 "it_IT.UTF-8" "en_US.UTF-8"',
            {"org.gnome.system.locale region": "'de_DE.UTF-8'"},
            lang="C.UTF-8",
        )
        # The same stand-in started straight from the login's environment. With a socket as its
        # input, `bash -c` reads ~/.bashrc, whose PATH can put the real systemd-cat first.
        subprocess.run(
            ["/usr/bin/bash", "-c", "exec systemd-cat -t athanor-sulphur-session true"],
            env=self.run_env,
            stdin=subprocess.DEVNULL,
            check=True,
        )
        baseline = self.recorded_environment()
        exported = {name for name, value in env.items() if baseline.get(name) != value}
        self.assertLessEqual({"LANG", "LANGUAGE", "XCURSOR_SIZE", "XDG_SESSION_CLASS", *FORMATS}, exported)
        names = {
            line
            for line in IMPORT_LIST.read_text().splitlines()
            if line and not line.startswith("#")
        }
        self.assertEqual(exported - names - NEVER_IMPORTED, set())
        self.assertFalse(names & NEVER_IMPORTED)


if __name__ == "__main__":
    unittest.main()
