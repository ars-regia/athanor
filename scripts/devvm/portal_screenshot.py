#!/usr/bin/python3
"""portal_screenshot.py MODE: one question of portal-screenshot-acceptance.sh, asked in the dev
VM's session as its user (doc_portal.md PT8; #1415, PR 1, criterion 2).

- perm-get: prints the `screenshot` permission of the caller's app id in the permission store,
  the words joined by commas, or `none` when it has none.
- perm-set VALUE: sets it to VALUE, words joined by commas, or deletes it for `none`.
- shot | shot-interactive: asks org.freedesktop.portal.Screenshot through the frontend and
  prints `<response> <uri>`, the uri `-` when the results carry none.
- direct: calls the backend's org.freedesktop.impl.portal.Screenshot itself, as a peer that is
  not the frontend, with `permission_store_checked` set, and prints the D-Bus error name, or
  `answered <response>` when it was not refused.

The caller runs over SSH, outside any app-*.scope, so the frontend gives it the empty app id
(xdg-desktop-portal 1.22.1, xdp-app-info-host.c, get_app_from_pid); the permission is read and
written for that id. The frontend sends Response to the caller alone (xdp-request.c), so the
subscription is on this connection, on the request path the frontend derives from the
handle_token, before the call.
"""

import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

STORE = (
    "org.freedesktop.impl.portal.PermissionStore",
    "/org/freedesktop/impl/portal/PermissionStore",
    "org.freedesktop.impl.portal.PermissionStore",
)
TABLE = "screenshot"
ID = "screenshot"
APP = ""
NOT_FOUND = "org.freedesktop.portal.Error.NotFound"
TIMEOUT_MS = 30_000

bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(dest, path, iface, method, args):
    return bus.call_sync(
        dest, path, iface, method, args, None, Gio.DBusCallFlags.NONE, TIMEOUT_MS, None
    )


def error_name(err):
    return Gio.DBusError.get_remote_error(err) or err.message


def perm_get():
    try:
        perms, _data = call(
            *STORE, "Lookup", GLib.Variant("(ss)", (TABLE, ID))
        ).unpack()
    except GLib.Error as err:
        if error_name(err) != NOT_FOUND:
            raise
        perms = {}
    words = perms.get(APP)
    print(",".join(words) if words else "none")


def perm_set(value):
    if value == "none":
        try:
            call(*STORE, "DeletePermission", GLib.Variant("(sss)", (TABLE, ID, APP)))
        except GLib.Error as err:
            if error_name(err) != NOT_FOUND:
                raise
        return
    call(
        *STORE,
        "SetPermission",
        GLib.Variant("(sbssas)", (TABLE, True, ID, APP, value.split(","))),
    )


def shot(interactive):
    token = "athanor_acceptance"
    sender = bus.get_unique_name()[1:].replace(".", "_")
    path = f"/org/freedesktop/portal/desktop/request/{sender}/{token}"
    loop = GLib.MainLoop()
    answer = []

    def responded(_conn, _sender, _path, _iface, _signal, params):
        answer.append(params.unpack())
        loop.quit()

    bus.signal_subscribe(
        None,
        "org.freedesktop.portal.Request",
        "Response",
        path,
        None,
        Gio.DBusSignalFlags.NONE,
        responded,
    )
    options = {
        "handle_token": GLib.Variant("s", token),
        "interactive": GLib.Variant("b", interactive),
    }
    call(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Screenshot",
        "Screenshot",
        GLib.Variant("(sa{sv})", ("", options)),
    )
    GLib.timeout_add(TIMEOUT_MS, loop.quit)
    loop.run()
    if not answer:
        sys.exit(f"no Response within {TIMEOUT_MS} ms")
    response, results = answer[0]
    print(response, results.get("uri", "-"))


def direct():
    options = {
        "permission_store_checked": GLib.Variant("b", True),
        "interactive": GLib.Variant("b", False),
    }
    try:
        reply = call(
            "org.freedesktop.impl.portal.desktop.athanor",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.impl.portal.Screenshot",
            "Screenshot",
            GLib.Variant(
                "(ossa{sv})",
                (
                    "/org/freedesktop/portal/desktop/request/acceptance/direct",
                    APP,
                    "",
                    options,
                ),
            ),
        )
    except GLib.Error as err:
        print(error_name(err))
        return
    print("answered", reply.unpack()[0])


def main(argv):
    match argv:
        case ["perm-get"]:
            perm_get()
        case ["perm-set", value]:
            perm_set(value)
        case ["shot"]:
            shot(False)
        case ["shot-interactive"]:
            shot(True)
        case ["direct"]:
            direct()
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
