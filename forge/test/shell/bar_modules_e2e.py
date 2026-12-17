#!/usr/bin/python3
"""bar_modules_e2e.py - the network, Bluetooth, audio and battery modules of athanor-bar
against the fixtures of system_fixtures.py (doc_bar.md, BR3, BR9, section 5 item 17).
rig.sh bar-modules-e2e runs it as scene.sh's RIG_HOLD, with `bar_session.py --fixtures` as
the scene's client.

Each module is one section in SECTIONS. A section drives the bar over AT-SPI and checks what
reached the mocks, never the reverse only. The last checks are the bar's memory with every
module loaded, and that no password typed here reached a file the bar can write or the rig
keeps.
"""

import os
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))

import system_fixtures as fx  # noqa: E402
from atspi_check import collect, find_application  # noqa: E402
from bar_e2e import (  # noqa: E402
    PID_FILE,
    PSS_LIMIT_KB,
    READY_FILE,
    alive,
    buttons,
    check,
    confirm_button,
    failures,
    labelled,
    press,
    pss_kb,
    showing,
    wait_for,
)
from gi.repository import Gio, GLib  # noqa: E402
from input_method_check import capture, capture_after  # noqa: E402

# Typed into the password entries. Searched for in every written file at the end.
PASSWORDS = ["correct horse battery", "staple-9-orbit"]
# The sections; Tasks 4 to 7 of the 2b.4 plan add network, bluetooth, audio and battery.
SECTIONS = []


def serves_agent(bus, name):
    """Whether the connection `name` serves the secret agent: the bar's other connection to
    the system bus, GIO's for logind and the shield, serves no object there."""
    try:
        (xml,) = fx.call(
            bus, name, SECRET_AGENT, "org.freedesktop.DBus.Introspectable", "Introspect", reply="(s)"
        )
    except GLib.Error:
        return False
    return "org.freedesktop.NetworkManager.SecretAgent" in xml


def bar_name(bus, pid, seconds=10):
    """The bar's unique name on the private system bus: the connection whose process is
    the bar and that serves the models' agents. The modules connect after READY=1, so the
    name is waited for."""
    deadline = time.monotonic() + seconds
    while True:
        (names,) = fx.call(
            bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "ListNames", reply="(as)",
        )
        for name in names:
            if not name.startswith(":"):
                continue
            (owner_pid,) = fx.call(
                bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                "GetConnectionUnixProcessID", "(s)", (name,), "(u)",
            )
            if owner_pid == pid and serves_agent(bus, name):
                return name
        if time.monotonic() > deadline:
            return None
        time.sleep(0.1)


# Where the bar can write under its Landlock rules and the rig keeps files: /out (logs,
# goldens, digests), the scene's XDG directories, the runtime directory and /tmp. The build
# tree and the binaries under /out are not the bar's output and are skipped, as are PNGs.
SKIPPED_UNDER_OUT = ("target", "bin")


def written_roots():
    roots = [Path("/out"), Path("/run/user/1000"), Path("/tmp")]
    for variable in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"):
        if os.environ.get(variable):
            roots.append(Path(os.environ[variable]))
    return roots


def regular_files(root):
    """Every regular file under root, recursively, without following links. Sockets, FIFOs,
    devices and links are left out by type; a file this process cannot read is reported."""
    for directory, subdirectories, names in os.walk(root):
        if Path(directory) == Path("/out"):
            subdirectories[:] = [name for name in subdirectories if name not in SKIPPED_UNDER_OUT]
        for name in names:
            path = Path(directory) / name
            if path.suffix == ".png" or not stat.S_ISREG(path.lstat().st_mode):
                continue
            yield path


def no_password_written():
    """No typed password in any regular file the bar can write or the rig keeps."""
    clean = True
    for root in written_roots():
        for path in regular_files(root):
            if not os.access(path, os.R_OK):
                print(f"cannot read {path} to scan it for a password", file=sys.stderr)
                clean = False
                continue
            data = path.read_bytes()
            if any(password.encode() in data for password in PASSWORDS):
                print(f"a password is in {path}", file=sys.stderr)
                clean = False
    return clean


NM_PATH = "/org/freedesktop/NetworkManager"
ACCESS_POINT = "org.freedesktop.NetworkManager.AccessPoint"
LAB_CONNECTION = f"{fx.NM_SETTINGS}/lab"
SECRET_AGENT = "/org/freedesktop/NetworkManager/SecretAgent"
AGENT_ERROR = "org.freedesktop.NetworkManager.SecretAgent."
RETRY_NOTE = "The password was not accepted. Try again."
NOT_COMPLETED = "The action did not complete."
ALLOW_INTERACTION, REQUEST_NEW = 0x1, 0x2


def showing_role(app, Atspi, role):
    """Every showing accessible of `role`, found afresh."""
    return collect(app, lambda node: node.get_role_name() == role and showing(node, Atspi))


def type_password(app, Atspi, password):
    """Types into the showing password entry through AT-SPI's EditableText."""
    entries = showing_role(app, Atspi, "password text")
    return bool(entries) and entries[0].set_text_contents(password)


def description(accessible):
    """The accessible description of `accessible`. The bar's Pair carries the device, the
    digits and the note in it, where GTK's pointed at the three labels with DescribedBy, a
    relation AccessKit's AT-SPI bridge does not send."""
    return None if accessible is None else accessible.get_description()


def press_confirm(app, Atspi, name):
    """Presses the confirmation's button `name` once it is sensitive."""
    _, button = confirm_button(app, Atspi, name)
    if button is None or not button.get_state_set().contains(Atspi.StateType.SENSITIVE):
        return False
    button.do_action(0)
    return True


def press_when_ready(app, Atspi, name, seconds=5):
    """Waits, as a read, until the confirmation's button `name` is sensitive, then presses it
    once outside the poll: an error from the press raises and is never pressed again."""
    ready = []

    def sensitive():
        _, button = confirm_button(app, Atspi, name)
        ready[:] = [button] if button is not None and button.get_state_set().contains(Atspi.StateType.SENSITIVE) else []
        return bool(ready)

    if not wait_for(sensitive, seconds):
        return False
    ready[0].do_action(0)
    return True


def mock_calls(bus, name, path, method):
    """The arguments of each call of `method` a dbusmock object received, from the mock's
    memory: nothing here goes through a log file."""
    (calls,) = fx.call(bus, name, path, fx.MOCK, "GetMethodCalls", "(s)", (method,), "(a(tav))")
    return [arguments for _, arguments in calls]


def mock_pids(template):
    found = []
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            argv = (proc / "cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        if b"dbusmock" in argv and template.encode() in argv:
            found.append(int(proc.name))
    return found


def property_of(bus, name, path, interface, prop):
    (value,) = fx.call(
        bus, name, path, "org.freedesktop.DBus.Properties", "Get", "(ss)", (interface, prop), "(v)"
    )
    return value


def press_again(lookup):
    """Presses the first widget `lookup` finds. A Sal page reopens its popover when its rows
    change, so the widget is looked up again, once the new popover shows it."""
    wait_for(lambda: bool(lookup()), 5)
    found = lookup()
    if found:
        found[0].do_action(0)


def open_popover(app, Atspi, button, content):
    """Opens the module's popover unless `content` already shows."""
    if not content():
        press(app, Atspi, button)
    return wait_for(content, 5)


def network(ctx):
    app, Atspi, bus = ctx.app, ctx.Atspi, ctx.bus

    def registrations():
        (count,) = fx.call(bus, fx.NM, fx.NM_AGENT_MANAGER, fx.FIXTURE, "Registrations", reply="(u)")
        return count

    def ask(flags):
        (index,) = fx.call(
            bus, fx.NM, fx.NM_AGENT_MANAGER, fx.FIXTURE, "AskSecrets", "(sosu)",
            (ctx.bar, LAB_CONNECTION, "Athanor Lab", flags), "(u)",
        )
        return index

    def result(index):
        (value,) = fx.call(bus, fx.NM, fx.NM_AGENT_MANAGER, fx.FIXTURE, "SecretsResult", "(u)", (index,), "(s)")
        return value

    def prompt_open():
        return bool(showing_role(app, Atspi, "password text"))

    check("the network module shows", wait_for(lambda: buttons(app, Atspi, "Network"), 10))
    check("the bar registered its secret agent once", wait_for(lambda: registrations() == 1, 5))
    # NetworkManager keeps one agent per ID and user: a second registrant is refused, and the
    # bar's agent keeps answering the prompts below.
    try:
        fx.call(
            bus, fx.NM, fx.NM_AGENT_MANAGER, "org.freedesktop.NetworkManager.AgentManager",
            "RegisterWithCapabilities", "(su)", ("os.athanor.Bar", 0),
        )
        second, message = "", ""
    except GLib.Error as err:
        second = Gio.DBusError.get_remote_error(err) or ""
        # PyGObject hands a copy of the error, so strip_remote_error cannot strip it.
        message = err.message.removeprefix(f"GDBus.Error:{second}: ")
    check("a second registration of the agent ID is refused", second == fx.NM_AGENT_HELD, second)
    check("with NetworkManager's message", message == fx.NM_AGENT_HELD_MESSAGE, message)
    check("and the bar's registration stands", registrations() == 1)
    check(
        "the network list opens with the connected network",
        open_popover(app, Atspi, "Network", lambda: buttons(app, Atspi, "Athanor Lab, connected")),
    )
    check("the wired state is shown", bool(labelled(app, Atspi, "label", "Wired: connected")))
    # A network's new signal icon is set on its row in place, and a strength inside the same icon
    # changes nothing: a rebuild would take the keyboard focus off a row, and a rebuilt row is a
    # new accessible, at a new path. So the row keeps its path, and what the person sees is read
    # from the output: the capture changes with the icon and stays with a strength inside it.
    def lab_row():
        found = buttons(app, Atspi, "Athanor Lab, connected")
        return found[0].path if found else None

    def set_strength(point, strength):
        fx.call(
            bus, fx.NM, f"{NM_PATH}/AccessPoint/{point}", "org.freedesktop.DBus.Properties", "Set", "(ssv)",
            (ACCESS_POINT, "Strength", GLib.Variant("y", strength)),
        )

    # The rig's theme draws the excellent and the good icon alike, so the strengths below are 82,
    # 40 and 50: the excellent icon, then the ok icon twice.
    shown = lab_row()
    # Settled, as the captures after it are: it is the reference the return to 82 is held to.
    picture = capture_after("bar-modules-network-0", None)
    check("the open popover settles on a picture", picture is not None)
    set_strength("lab", 40)
    redrawn = capture_after("bar-modules-network-1", picture)
    check("a new signal icon is drawn on the row", redrawn is not None)
    check("and the row stays the same accessible", shown is not None and lab_row() == shown)
    set_strength("lab", 50)
    time.sleep(1)
    check("a strength inside the same icon keeps the row", lab_row() == shown)
    check(
        "and the picture",
        redrawn is not None and capture("bar-modules-network-2") == redrawn,
    )
    set_strength("lab", 82)
    check(
        "the strength back, the icon follows on the same row",
        redrawn is not None
        and capture_after("bar-modules-network-3", redrawn) is not None
        and lab_row() == shown,
    )
    # The icon on the way back is the first one, not merely another. The bar's clock starts at
    # 10:00:00 under FAKETIME and these captures run seconds after it starts, so the clock shows
    # the same minute and the same icon draws the same picture.
    check("and it is the icon the row began with", capture("bar-modules-network-4") == picture)
    check("an open network is listed by name", bool(buttons(app, Atspi, "Corner Café")))
    campus = buttons(app, Atspi, "Campus, needs Settings")
    check(
        "an 802.1X network says it needs Settings and cannot be pressed",
        bool(campus) and not campus[0].get_state_set().contains(Atspi.StateType.SENSITIVE),
    )

    # A new WPA2 network: the password goes inline to AddAndActivateConnection.
    press(app, Atspi, "Home Network, secured")
    check("a secured network asks for its password", wait_for(prompt_open, 5))
    type_password(app, Atspi, "short")
    check("Connect stays off for a password WPA2 refuses", not press_confirm(app, Atspi, "Connect"))
    type_password(app, Atspi, PASSWORDS[0])
    check("Connect sends the password", press_when_ready(app, Atspi, "Connect"))

    def joined():
        return mock_calls(bus, fx.NM, NM_PATH, "AddAndActivateConnection")

    check("NetworkManager received one AddAndActivateConnection", wait_for(lambda: len(joined()) == 1, 10))
    security = joined()[0][0].get("802-11-wireless-security", {}) if joined() else {}
    check("the connection carries the typed password and WPA-PSK", security.get("psk") == PASSWORDS[0]
          and security.get("key-mgmt") == "wpa-psk")
    check("the password page closed", wait_for(lambda: not prompt_open(), 5))

    # The secret agent, as NetworkManager calls it.
    first = ask(ALLOW_INTERACTION)
    check("GetSecrets opens the password prompt", wait_for(prompt_open, 5))
    second = ask(ALLOW_INTERACTION)
    check("a second request while one is open gets NoSecrets",
          wait_for(lambda: result(second) == f"error:{AGENT_ERROR}NoSecrets", 5))
    check("and the first stays open", result(first) == "pending" and prompt_open())
    fx.call(bus, fx.NM, fx.NM_AGENT_MANAGER, fx.FIXTURE, "CancelSecrets", "(so)", (ctx.bar, LAB_CONNECTION))
    check("CancelGetSecrets withdraws the prompt",
          wait_for(lambda: result(first) == f"error:{AGENT_ERROR}AgentCanceled" and not prompt_open(), 5))
    third = ask(ALLOW_INTERACTION | REQUEST_NEW)
    check("a request for a new password says the old one was refused",
          wait_for(lambda: labelled(app, Atspi, "label", RETRY_NOTE), 5))
    type_password(app, Atspi, PASSWORDS[1])
    check("Connect answers GetSecrets with the typed password",
          press_when_ready(app, Atspi, "Connect")
          and wait_for(lambda: result(third) == f"reply:{PASSWORDS[1]}", 5))
    fourth = ask(ALLOW_INTERACTION)
    wait_for(prompt_open, 5)
    press(app, Atspi, "Cancel")
    check("Cancel answers UserCanceled", wait_for(lambda: result(fourth) == f"error:{AGENT_ERROR}UserCanceled", 5))

    # The agent refuses any process that is not NetworkManager, without a prompt.
    request = GLib.Variant(
        "(a{sa{sv}}osasu)",
        (
            {"802-11-wireless-security": {"key-mgmt": GLib.Variant("s", "wpa-psk")}},
            LAB_CONNECTION, "802-11-wireless-security", [], ALLOW_INTERACTION,
        ),
    )
    try:
        bus.call_sync(ctx.bar, SECRET_AGENT, "org.freedesktop.NetworkManager.SecretAgent", "GetSecrets",
                      request, None, Gio.DBusCallFlags.NONE, 5000, None)
        refused = False
    except GLib.Error as err:
        refused = Gio.DBusError.get_remote_error(err) == f"{AGENT_ERROR}PermissionDenied"
    check("a GetSecrets from another process is refused", refused)
    check("and opens no prompt", not prompt_open())

    # Airplane mode is NetworkManager's two radio switches. A Sal switch is a toggle button,
    # pressed when on.
    def airplane():
        return labelled(app, Atspi, "toggle button", "Airplane mode")

    def airplane_on():
        found = airplane()
        return bool(found) and found[0].get_state_set().contains(Atspi.StateType.PRESSED)

    open_popover(app, Atspi, "Network", airplane)
    airplane()[0].do_action(0)
    check("airplane mode turns Wi-Fi and mobile broadband off", wait_for(
        lambda: property_of(bus, fx.NM, NM_PATH, fx.NM, "WirelessEnabled") is False
        and property_of(bus, fx.NM, NM_PATH, fx.NM, "WwanEnabled") is False, 5))
    check("the airplane switch shows it on", wait_for(airplane_on, 5))
    press_again(airplane)
    check("and back on", wait_for(lambda: property_of(bus, fx.NM, NM_PATH, fx.NM, "WirelessEnabled") is True, 5))

    # The VPN switch activates the saved VPN profile. Wi-Fi back on brings its networks back,
    # and the page reopens its popover with them.
    def vpn():
        return labelled(app, Atspi, "toggle button", "Office VPN")

    wait_for(lambda: bool(buttons(app, Atspi, "Home Network, secured")), 5)
    check("the VPN is listed", wait_for(lambda: bool(vpn()), 5))
    press_again(vpn)
    check("the VPN switch asks NetworkManager to activate the VPN", wait_for(
        lambda: any(str(args[0]).startswith(fx.NM_SETTINGS) and args[1] == "/"
                    for args in mock_calls(bus, fx.NM, NM_PATH, "ActivateConnection")), 5))
    press(app, Atspi, "Network")

    def restart(held=None):
        for pid in mock_pids(fx.NM_TEMPLATE):
            os.kill(pid, signal.SIGTERM)
        check("without NetworkManager the module hides", wait_for(lambda: not buttons(app, Atspi, "Network"), 10))
        ctx.spawned.append(fx.networkmanager(bus, held))
        check("NetworkManager back: the module shows again", wait_for(lambda: buttons(app, Atspi, "Network"), 10))

    # NetworkManager restarts with the agent ID held by another process of this user: the bar
    # is refused, says so once and does not ask again.
    client_log = Path("/out") / f"{os.environ['RIG_TAG']}-client.log"

    def held_lines():
        text = client_log.read_text(encoding="utf-8", errors="replace") if client_log.exists() else ""
        return text.count("another process of this user already holds the NetworkManager secret agent; this bar will not prompt for Wi-Fi secrets")

    before = held_lines()
    restart(held=bus.get_unique_name())
    check("the bar says once that another process holds its agent ID", wait_for(lambda: held_lines() == before + 1, 10))
    time.sleep(3)  # longer than the first wait before another registration
    check("and does not register again", registrations() == 0 and held_lines() == before + 1)

    # NetworkManager restarts with the ID free: the module comes back and the agent registers.
    restart()
    check("the agent registered with the new NetworkManager", wait_for(lambda: registrations() == 1, 10))


SECTIONS.append(network)


BLUEZ_AGENT = "/os/athanor/Bar/BluezAgent"
ADAPTER = "/org/bluez/hci0"
REJECTED = "org.bluez.Error.Rejected"


def device_path(alias):
    (address,) = [address for address, name, _, _ in fx.DEVICES if name == alias]
    return f"{ADAPTER}/dev_{address.replace(':', '_')}"


def bluetooth(ctx):
    app, Atspi, bus = ctx.app, ctx.Atspi, ctx.bus
    device1 = "org.bluez.Device1"

    def confirm(alias, passkey):
        (index,) = fx.call(
            bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "RequestConfirmation", "(sou)",
            (ctx.bar, device_path(alias), passkey), "(u)",
        )
        return index

    def request(method, alias):
        (index,) = fx.call(
            bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "AgentRequest", "(sso)",
            (ctx.bar, method, device_path(alias)), "(u)",
        )
        return index

    def result(index):
        (value,) = fx.call(bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "ConfirmationResult", "(u)", (index,), "(s)")
        return value

    def adapter(prop):
        return property_of(bus, fx.BLUEZ, ADAPTER, "org.bluez.Adapter1", prop)

    check("the Bluetooth module shows", wait_for(lambda: buttons(app, Atspi, "Bluetooth"), 10))
    check(
        "the bar is BlueZ's default agent",
        wait_for(lambda: fx.call(bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "DefaultAgent", reply="(s)")[0] == BLUEZ_AGENT, 5),
    )
    # The template does not keep who registered the agent; the fixture's Pair needs it.
    fx.call(bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "AgentOwner", "(s)", (ctx.bar,))
    # The template's adapter starts bondable, as bluetoothd makes it once an agent registers:
    # the bar turns that off, and turns it on only for its own pairing.
    check("the bar makes the adapter unbondable", wait_for(lambda: adapter("Pairable") is False, 5))

    def pairable_at_pair():
        return fx.call(bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "PairableAtPair", reply="(s)")[0]
    check(
        "the list shows the connected headphones first",
        open_popover(app, Atspi, "Bluetooth", lambda: buttons(app, Atspi, "Headphones, connected")),
    )
    check("a paired, disconnected device is listed", bool(buttons(app, Atspi, "Keyboard")))
    check("an open popover discovers", wait_for(lambda: adapter("Discovering") is True, 5))

    def power():
        return labelled(app, Atspi, "toggle button", "Bluetooth")

    def power_off():
        # Read once: the page rebuilds its rows when the adapter turns off.
        found = power()
        return bool(found) and not found[0].get_state_set().contains(Atspi.StateType.PRESSED)

    power()[0].do_action(0)
    check("the switch turns the adapter off", wait_for(lambda: adapter("Powered") is False, 5))
    check("the switch shows it off", wait_for(power_off, 5))
    press_again(power)
    check("and on again", wait_for(lambda: adapter("Powered") is True, 5))
    # The mock says Powered before the bar shows it: the bar then reopens its popover at the size
    # of the rows it shows again. The requests below start once it has, so that a read after
    # them sees the popover they leave, not the one the power switch is still replacing (#1580).
    check(
        "the popover shows the devices again",
        wait_for(lambda: buttons(app, Atspi, "Headphones, connected"), 5),
    )

    # Requests the person did not start from the bar (maintainer decision D8): rejected by the
    # agent before anything shows, and no open popover closes.
    unsolicited = confirm("Speaker", 111111)
    check(
        "an unsolicited RequestConfirmation from BlueZ is rejected",
        wait_for(lambda: result(unsolicited) == f"error:{REJECTED}", 5),
    )
    check("and shows no digits", not labelled(app, Atspi, "label", "111111"))
    check("and the popover stays open", bool(buttons(app, Atspi, "Headphones, connected")))
    check(
        "the device stays unpaired",
        property_of(bus, fx.BLUEZ, device_path("Speaker"), device1, "Paired") is False,
    )
    for method in ("RequestAuthorization", "AuthorizeService", "DisplayPasskey", "RequestPinCode", "RequestPasskey"):
        index = request(method, "Speaker")
        check(f"an unsolicited {method} is rejected", wait_for(lambda: result(index) == f"error:{REJECTED}", 5))
    check("DisplayPasskey showed nothing", not labelled(app, Atspi, "label", "222333"))

    # Pairing a device the person pressed: bluetoothd asks for the six digits (the fixture's
    # Pair), the person confirms, then the bar trusts and connects it. The BlueZ mock is
    # blocked while the page is open, so nothing below calls it until Pair is pressed.
    check("a nearby device is listed while discovering", wait_for(lambda: buttons(app, Atspi, "Phone"), 10))
    # While the Phone pairs, BlueZ first asks about the Speaker: the agent answers only the
    # device the person pressed, not whichever device asks while a pairing is in progress.
    (other,) = fx.call(
        bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "AlsoAsk", "(o)", (device_path("Speaker"),), "(u)",
    )
    press(app, Atspi, "Phone")
    check("pressing it shows the digits BlueZ sent", wait_for(lambda: labelled(app, Atspi, "label", fx.PAIRING_CODE), 10))
    check("another device's request during the pairing shows nothing", not labelled(app, Atspi, "label", str(fx.OTHER_PASSKEY)))
    check(
        "the Pair button is described by the device, the digits and the note",
        description(confirm_button(app, Atspi, "Pair")[1])
        == f"Pair with Phone? {fx.PAIRING_CODE} Pair only if Phone shows the same number.",
    )
    check("Pair confirms", press_when_ready(app, Atspi, "Pair"))
    phone = device_path("Phone")
    check("the device is paired", wait_for(lambda: property_of(bus, fx.BLUEZ, phone, device1, "Paired") is True, 10))
    check("trusts it", wait_for(lambda: property_of(bus, fx.BLUEZ, phone, device1, "Trusted") is True, 5))
    check("and was rejected", wait_for(lambda: result(other) == f"error:{REJECTED}", 5))
    check("the adapter was bondable while Pair ran", pairable_at_pair() == "true")
    check("and is unbondable again after it", wait_for(lambda: adapter("Pairable") is False, 5))
    # Pair closes the popover, as Connect does in the network module; opened again, it shows
    # the device connected and discovers again.
    check(
        "and connects it",
        open_popover(app, Atspi, "Bluetooth", lambda: buttons(app, Atspi, "Phone, connected")),
    )

    # Cancel on the page: the agent rejects, BlueZ fails the pairing, the device stays unpaired.
    wait_for(lambda: buttons(app, Atspi, "Speaker"), 10)
    press(app, Atspi, "Speaker")
    check("a second pairing shows its digits", wait_for(lambda: labelled(app, Atspi, "label", fx.PAIRING_CODE), 10))
    press(app, Atspi, "Cancel")
    check("Cancel closes the page", wait_for(lambda: not labelled(app, Atspi, "label", fx.PAIRING_CODE), 5))
    check(
        "and the device stays unpaired",
        wait_for(lambda: property_of(bus, fx.BLUEZ, device_path("Speaker"), device1, "Paired") is False, 5),
    )
    check("a cancelled pairing leaves the adapter unbondable", wait_for(lambda: adapter("Pairable") is False, 5))

    # The agent refuses any process that is not bluetoothd.
    try:
        bus.call_sync(
            ctx.bar, BLUEZ_AGENT, "org.bluez.Agent1", "RequestConfirmation",
            GLib.Variant("(ou)", (device_path("Keyboard"), 222222)), None, Gio.DBusCallFlags.NONE, 5000, None,
        )
        refused = False
    except GLib.Error as err:
        refused = Gio.DBusError.get_remote_error(err) == REJECTED
    check("a RequestConfirmation from another process is rejected", refused)
    check("and shows no code", not labelled(app, Atspi, "label", "222222"))

    if buttons(app, Atspi, "Headphones, connected"):
        press(app, Atspi, "Bluetooth")
    check("closing the popover stops discovery", wait_for(lambda: adapter("Discovering") is False, 5))


SECTIONS.append(bluetooth)


def audio(ctx):
    app, Atspi = ctx.app, ctx.Atspi
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)

    def slider(name):
        found = labelled(app, Atspi, "slider", name)
        return found[0] if found else None

    def near(name, percent):
        found = slider(name)
        return found is not None and abs(found.get_current_value() - percent) < 1.0

    def switch(name):
        found = labelled(app, Atspi, "toggle button", name)
        return found[0] if found else None

    # Not a fix of #2019: each new pulse client opens PipeWire's metadata bind window, which drops
    # real changes for the clients already bound (pipewire#5612), so polling with fresh clients
    # during a switch would make the scene flaky and could hide other failures. One long-lived
    # client reports the server's changes, and the default is read at most once per poll in which
    # their count rose. Each such read is itself a fresh client, so an unrelated server change
    # between the baseline and the press can still open the window: a narrow path, not closed here.
    events = Path("/out") / f"{os.environ['RIG_TAG']}-pactl-subscribe.log"
    with events.open("w", encoding="utf-8") as log:
        subscriber = subprocess.Popen(["pactl", "subscribe"], stdout=log, stderr=subprocess.STDOUT)
        ctx.spawned.append(subscriber)

    def server_changes():
        return events.read_text(encoding="utf-8").count("Event 'change' on server")

    def becomes_default(name, seen, seconds=5):
        """Whether the default sink reads `name`, asked at most once per poll in which the server
        changes counted past `seen`, within `seconds`; and, when not, what was seen."""
        deadline = time.monotonic() + seconds
        last = "never read"
        while time.monotonic() < deadline:
            changes = server_changes()
            if changes > seen:
                seen = changes
                last = fx.pactl("get-default-sink").strip()
                if last == name:
                    return True, ""
            time.sleep(0.1)
        state = "running" if subscriber.poll() is None else f"exited with {subscriber.returncode}"
        tail = events.read_text(encoding="utf-8").splitlines()[-5:]
        return False, f"server changes {seen}, default last read {last!r}, subscriber {state}, log tail {tail}"

    check("the audio module shows", wait_for(lambda: buttons(app, Atspi, "Sound"), 15))
    check("the popover shows the output volume", open_popover(app, Atspi, "Sound", lambda: slider("Output volume")))
    check("the output slider shows the default sink's 40 %", wait_for(lambda: near("Output volume", 40), 5))
    check("the input slider shows the microphone's 55 %", near("Input volume", 55))
    check("the device in use is marked", bool(buttons(app, Atspi, "Speakers, in use")))

    seen = server_changes()
    press(app, Atspi, "Headphones")
    became, why = becomes_default("headphones", seen)
    check("choosing Headphones makes it the default sink", became, why)
    check("and the slider follows it to 70 %", wait_for(lambda: near("Output volume", 70), 5))

    switch("Mute output").do_action(0)
    check("the mute switch mutes the sink", wait_for(lambda: "yes" in fx.pactl("get-sink-mute", "headphones"), 5))
    wait_for(lambda: switch("Mute output").get_state_set().contains(Atspi.StateType.PRESSED), 5)
    switch("Mute output").do_action(0)
    check("and unmutes it", wait_for(lambda: "no" in fx.pactl("get-sink-mute", "headphones"), 5))

    slider("Output volume").set_current_value(25.0)
    check("the slider sets the volume", wait_for(lambda: "25%" in fx.pactl("get-sink-volume", "headphones"), 5))
    fx.pactl("set-sink-volume", "headphones", "60%")
    check("a change made elsewhere reaches the slider", wait_for(lambda: near("Output volume", 60), 5))

    # The media controls follow the MPRIS player.
    check("the playing track is shown", wait_for(lambda: labelled(app, Atspi, "label", "Night Drive"), 10))
    check("with its artist", bool(labelled(app, Atspi, "label", "Calmo")))
    press(app, Atspi, "Pause")
    check(
        "Pause reaches the player",
        wait_for(lambda: len(mock_calls(session, fx.PLAYER, fx.MPRIS_PATH, "PlayPause")) == 1, 5),
    )
    check("and the button becomes Play", wait_for(lambda: buttons(app, Atspi, "Play"), 5))

    # The sound server restarts: the module hides, then comes back on its own.
    for pid in fx.pids_of("pipewire-pulse"):
        os.kill(pid, signal.SIGTERM)
    check("without a sound server the module hides", wait_for(lambda: not buttons(app, Atspi, "Sound"), 10))
    ctx.spawned.append(fx.pipewire_pulse(subprocess.DEVNULL))
    check("the sound server back: the module shows within 15 s", wait_for(lambda: buttons(app, Atspi, "Sound"), 15))
    check("the bar survived the restart", alive(ctx.pid))


SECTIONS.append(audio)


def battery(ctx):
    app, Atspi, bus = ctx.app, ctx.Atspi, ctx.bus
    logind_log = Path("/out") / f"{os.environ['RIG_TAG']}-logind.log"
    profiles_path = "/org/freedesktop/UPower/PowerProfiles"

    def radio(name):
        found = labelled(app, Atspi, "radio button", name)
        return found[0] if found else None

    def checked(name):
        found = radio(name)
        return found is not None and found.get_state_set().contains(Atspi.StateType.CHECKED)

    def brightness():
        found = labelled(app, Atspi, "slider", "Screen brightness")
        return found[0] if found else None

    def brightness_is(percent):
        # One query of the accessibility tree: the slider can leave it between two.
        slider = brightness()
        return slider is not None and abs(slider.get_current_value() - percent) < 1.0

    def display_device(state, percent, to_empty, to_full, present):
        fx.call(
            bus, fx.UPOWER, "/org/freedesktop/UPower", fx.MOCK, "SetupDisplayDevice", "(uuddddxxbsu)",
            (2, state, percent, percent / 2, 50.0, 10.0, to_empty, to_full, present, "", 1),
        )

    check("the battery module shows", wait_for(lambda: buttons(app, Atspi, "Battery"), 10))
    module = buttons(app, Atspi, "Battery")
    check(
        "the module describes the charge and the time left",
        bool(module) and module[0].get_description() == "72 %, 3 h 25 min left",
        module[0].get_description() if module else "",
    )
    check(
        "the popover shows the charge",
        open_popover(app, Atspi, "Battery", lambda: labelled(app, Atspi, "label", "3 h 25 min left")),
    )
    check("the active profile is Balanced", checked("Balanced"))
    radio("Performance").do_action(0)
    check(
        "choosing Performance reaches the profiles daemon",
        wait_for(lambda: property_of(bus, fx.PROFILES, profiles_path, fx.PROFILES, "ActiveProfile") == "performance", 5),
    )
    fx.call(
        bus, fx.PROFILES, profiles_path, "org.freedesktop.DBus.Properties", "Set", "(ssv)",
        (fx.PROFILES, "ActiveProfile", GLib.Variant("s", "power-saver")),
    )
    check("a profile chosen elsewhere is shown", wait_for(lambda: checked("Power saver"), 5))

    check(
        "the brightness slider shows the backlight's 60 %",
        brightness_is(60.0),
    )
    brightness().set_current_value(30.0)
    check(
        "the slider sets the brightness through logind",
        wait_for(lambda: "SetBrightness backlight intel_backlight 300" in logind_log.read_text(encoding="utf-8"), 5),
    )
    # logind refuses a level under 100: the slider goes back to the backlight's level and the
    # popover says the action did not complete.
    check("no note before an action fails", not labelled(app, Atspi, "label", NOT_COMPLETED))
    brightness().set_current_value(5.0)
    check(
        "a refused brightness puts the slider back",
        wait_for(lambda: brightness_is(30.0), 5),
    )
    check("and the popover says the action did not complete", wait_for(lambda: labelled(app, Atspi, "label", NOT_COMPLETED), 5))

    display_device(1, 15.0, 0, 5400, True)
    check("charging shows the time until full", wait_for(lambda: labelled(app, Atspi, "label", "1 h 30 min until full"), 5))
    check("and the new charge", bool(labelled(app, Atspi, "label", "15 %")))
    display_device(2, 72.0, 12300, 0, False)
    check("without a present battery the module hides", wait_for(lambda: not buttons(app, Atspi, "Battery"), 5))
    display_device(2, 72.0, 12300, 0, True)
    check("the battery back, the module shows again", wait_for(lambda: buttons(app, Atspi, "Battery"), 5))


SECTIONS.append(battery)


def main():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    if not check("READY=1 on NOTIFY_SOCKET", wait_for(READY_FILE.exists, 10)):
        return 1
    pid = int(PID_FILE.read_text(encoding="utf-8"))
    app = find_application(Atspi, "athanor-bar")
    if not check("the bar is on the accessibility bus", app is not None):
        return 1
    bus = fx.system_bus()
    for service in (fx.NM, fx.BLUEZ, fx.UPOWER, fx.PROFILES):
        check(f"the fixture {service} is up", fx.has_owner(bus, service))
    sinks = fx.pactl("list", "short", "sinks")
    check("the sound server lists both null sinks", "speakers" in sinks and "headphones" in sinks, sinks)
    name = bar_name(bus, pid)
    if not check("the bar is on the private system bus", name is not None):
        return 1
    # `spawned`: the services a section restarts, stopped here; bar_session.py stops the rest.
    context = SimpleNamespace(app=app, Atspi=Atspi, bus=bus, bar=name, pid=pid, spawned=[])
    for section in SECTIONS:
        section(context)
    for process in context.spawned:
        process.terminate()
    check("the bar is still running", alive(pid))
    pss = pss_kb(pid)
    print(f"athanor-bar PSS with every module loaded: {pss} kB")
    check(
        "PSS at rest within 64 MB with every module loaded (item 17)",
        pss is not None and pss <= PSS_LIMIT_KB,
        f"{pss} kB",
    )
    check("no typed password in any file the bar can write or the rig keeps", no_password_written())
    if failures:
        print(f"bar-modules-e2e: {len(failures)} failed", file=sys.stderr)
        return 1
    print("bar-modules-e2e: every check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
