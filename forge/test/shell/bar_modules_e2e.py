#!/usr/bin/python3
"""bar_modules_e2e.py - the network, Bluetooth, audio and battery modules of athanor-bar
against the fixtures of system_fixtures.py (doc_bar.md, BR3, BR9, section 5 item 17).
rig.sh bar-modules-e2e runs it as scene.sh's RIG_HOLD, with `bar_session.py --fixtures` as
the scene's client.

Each module is one section in SECTIONS. A section drives the bar over AT-SPI and checks what
reached the mocks, never the reverse only. The last checks are the bar's memory with every
module loaded.
"""

import os
import signal
import subprocess
import sys
import threading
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
    failures,
    labelled,
    press,
    pss_kb,
    showing,
    wait_for,
)
from gi.repository import Gio, GLib  # noqa: E402
from input_method_check import capture, capture_after  # noqa: E402

# The sections; Tasks 4 to 7 of the 2b.4 plan add network, bluetooth, audio and battery.
SECTIONS = []


def bar_names(bus, pid, seconds=10):
    """The bar's unique names on the private system bus: every connection whose process is
    the bar. The modules connect after READY=1, so a first name is waited for."""
    deadline = time.monotonic() + seconds
    while True:
        (names,) = fx.call(
            bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "ListNames", reply="(as)",
        )
        found = []
        for name in names:
            if not name.startswith(":"):
                continue
            (owner_pid,) = fx.call(
                bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                "GetConnectionUnixProcessID", "(s)", (name,), "(u)",
            )
            if owner_pid == pid:
                found.append(name)
        if found or time.monotonic() > deadline:
            return found
        time.sleep(0.1)


def serves_none(bus, names, path, interface, method, args):
    """Whether no connection in `names` serves `method` at `path`: each answers that it has no
    such object, interface or method, or, a connection that serves no object at all (zbus's,
    without an object server), never answers."""
    for name in names:
        try:
            bus.call_sync(name, path, interface, method, args, None, Gio.DBusCallFlags.NONE, 5000, None)
            return False
        except GLib.Error as err:
            silent = err.matches(Gio.io_error_quark(), Gio.IOErrorEnum.TIMED_OUT)
            if not silent and Gio.DBusError.get_remote_error(err) not in UNSERVED:
                return False
    return bool(names)


NM_PATH = "/org/freedesktop/NetworkManager"
ACCESS_POINT = "org.freedesktop.NetworkManager.AccessPoint"
LAB_CONNECTION = f"{fx.NM_SETTINGS}/lab"
SECRET_AGENT = "/org/freedesktop/NetworkManager/SecretAgent"
NOT_COMPLETED = "The action did not complete."
ALLOW_INTERACTION = 0x1


def showing_role(app, Atspi, role):
    """Every showing accessible of `role`, found afresh."""
    return collect(app, lambda node: node.get_role_name() == role and showing(node, Atspi))


def description(accessible):
    """The accessible description of `accessible`. The bar's Pair carries the device, the
    digits and the note in it, where GTK's pointed at the three labels with DescribedBy, a
    relation AccessKit's AT-SPI bridge does not send."""
    return None if accessible is None else accessible.get_description()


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


def popover_open(app, Atspi, button):
    """Whether the bar says that `button`'s popover is open. Its content does not say it: while
    the bar replaces the popover, it is open and shows nothing."""
    state = []

    def read():
        found = buttons(app, Atspi, button)
        if found:
            state.append(found[0].get_state_set().contains(Atspi.StateType.EXPANDED))
        return bool(found)

    if not wait_for(read, 5):
        raise RuntimeError(f"cannot read whether the popover of {button} is open")
    return state[-1]


def open_popover(app, Atspi, button, content):
    """Opens the module's popover, or leaves it open: a press on its button would close it."""
    if not popover_open(app, Atspi, button):
        press(app, Atspi, button)
    return wait_for(content, 5)


OSD = "os.athanor.Osd1"
OSD_XML = f"""<node><interface name="{OSD}">
<method name="SetAirplane"><arg name="on" type="b" direction="in"/></method>
</interface></node>"""


def airplane_osd(bus):
    """Airplane mode's part of athanor-osd, which this scene does not run: serves SetAirplane on
    the session bus and carries it out on NetworkManager's two switches. Returns what is asked."""
    asked = []
    ready = threading.Event()

    def called(_bus, _sender, _path, _interface, _method, parameters, invocation):
        (on,) = parameters.unpack()
        asked.append(on)
        for radio in ("WirelessEnabled", "WwanEnabled"):
            fx.call(
                bus,
                fx.NM,
                NM_PATH,
                "org.freedesktop.DBus.Properties",
                "Set",
                "(ssv)",
                (fx.NM, radio, GLib.Variant("b", not on)),
            )
        invocation.return_value(None)

    def serve():
        # A context of its own: the scene's thread runs no loop.
        context = GLib.MainContext()
        context.push_thread_default()
        session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        interface = Gio.DBusNodeInfo.new_for_xml(OSD_XML).lookup_interface(OSD)
        session.register_object("/os/athanor/Osd1", interface, called, None, None)
        fx.call(
            session,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            "(su)",
            (OSD, 0),
            "(u)",
        )
        ready.set()
        GLib.MainLoop.new(context, False).run()

    threading.Thread(target=serve, daemon=True).start()
    check("the scene serves athanor-osd's SetAirplane", ready.wait(5))
    return asked


def close_popover(app, Atspi, button):
    """Closes the module's popover, or leaves it closed: a press on its button would open it."""
    if popover_open(app, Atspi, button):
        press(app, Atspi, button)


def network(ctx):
    app, Atspi, bus = ctx.app, ctx.Atspi, ctx.bus

    def registrations():
        (count,) = fx.call(bus, fx.NM, fx.NM_AGENT_MANAGER, fx.FIXTURE, "Registrations", reply="(u)")
        return count

    def prompt_open():
        return bool(showing_role(app, Atspi, "password text"))

    # A GetSecrets as NetworkManager would send it, from this process: the bar serves no agent.
    request = GLib.Variant(
        "(a{sa{sv}}osasu)",
        (
            {"802-11-wireless-security": {"key-mgmt": GLib.Variant("s", "wpa-psk")}},
            LAB_CONNECTION, "802-11-wireless-security", [], ALLOW_INTERACTION,
        ),
    )

    def no_agent():
        return serves_none(bus, ctx.bar, SECRET_AGENT, "org.freedesktop.NetworkManager.SecretAgent",
                           "GetSecrets", request)

    check("the network module shows", wait_for(lambda: buttons(app, Atspi, "Network"), 10))
    # The models have connected: every connection of the bar is on the bus now.
    ctx.bar = bar_names(bus, ctx.pid)
    # Wi-Fi passwords are athanor-polkit-agent's (doc_lock_and_prompts.md, LP12), which this
    # scene does not run: the bar registers no secret agent and serves none.
    check("the bar registers no NetworkManager secret agent", not wait_for(lambda: registrations() > 0, 3))
    check("and serves no SecretAgent object", no_agent())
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

    # A new WPA2 network is joined without its password: NetworkManager asks the session's
    # secret agent for it, and the bar shows no password field.
    press(app, Atspi, "Home Network, secured")

    def joined():
        return mock_calls(bus, fx.NM, NM_PATH, "AddAndActivateConnection")

    check("NetworkManager received one AddAndActivateConnection", wait_for(lambda: len(joined()) == 1, 10))
    security = joined()[0][0].get("802-11-wireless-security", {}) if joined() else {}
    check("the connection carries WPA-PSK and no password", security.get("key-mgmt") == "wpa-psk"
          and "psk" not in security)
    check("and the bar shows no password field", not prompt_open())

    # Airplane mode is athanor-osd's to set; the switch shows NetworkManager's two radio switches.
    # A Sal switch is a toggle button, pressed when on.
    asked = airplane_osd(bus)

    def airplane():
        return labelled(app, Atspi, "toggle button", "Airplane mode")

    def airplane_on():
        found = airplane()
        return bool(found) and found[0].get_state_set().contains(Atspi.StateType.PRESSED)

    open_popover(app, Atspi, "Network", airplane)
    press_again(airplane)
    off = check("airplane mode turns Wi-Fi and mobile broadband off", wait_for(
        lambda: property_of(bus, fx.NM, NM_PATH, fx.NM, "WirelessEnabled") is False
        and property_of(bus, fx.NM, NM_PATH, fx.NM, "WwanEnabled") is False, 5))
    check("the airplane switch shows it on", wait_for(airplane_on, 5))
    press_again(airplane)
    check("and back on", off and wait_for(
        lambda: property_of(bus, fx.NM, NM_PATH, fx.NM, "WirelessEnabled") is True, 5))
    check("the bar asked athanor-osd for both", asked == [True, False])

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
    close_popover(app, Atspi, "Network")

    # NetworkManager restarts: the module comes back, and the bar still registers no agent.
    for pid in mock_pids(fx.NM_TEMPLATE):
        os.kill(pid, signal.SIGTERM)
    hidden = check("without NetworkManager the module hides", wait_for(
        lambda: not buttons(app, Atspi, "Network"), 10))
    ctx.spawned.append(fx.networkmanager(bus))
    check("NetworkManager back: the module shows again", hidden and wait_for(
        lambda: buttons(app, Atspi, "Network"), 10))
    check("and the bar registers no agent with it", not wait_for(lambda: registrations() > 0, 3))


SECTIONS.append(network)


BLUEZ_AGENT = "/os/athanor/SessionDaemon/BluezAgent"
ADAPTER = "/org/bluez/hci0"
# What a bus answers a call to an object or interface its peer does not serve.
UNSERVED = {
    "org.freedesktop.DBus.Error.UnknownObject",
    "org.freedesktop.DBus.Error.UnknownInterface",
    "org.freedesktop.DBus.Error.UnknownMethod",
}


def bluetooth(ctx):
    app, Atspi, bus = ctx.app, ctx.Atspi, ctx.bus

    def adapter(prop):
        return property_of(bus, fx.BLUEZ, ADAPTER, "org.bluez.Adapter1", prop)

    check("the Bluetooth module shows", wait_for(lambda: buttons(app, Atspi, "Bluetooth"), 10))
    # athanor-sessiond owns the session's one pairing agent (doc_session_daemons.md SD24), and
    # this scene does not run it: the bar registers none and leaves the adapter as bluetoothd
    # made it. The agent's requests and pairings are athanor-sessiond's tests (tests/agents.rs).
    check(
        "the bar registers no BlueZ agent",
        fx.call(bus, fx.BLUEZ, "/org/bluez", fx.FIXTURE, "DefaultAgent", reply="(s)")[0] == "",
    )
    check("and serves no agent object", serves_none(
        bus, ctx.bar, BLUEZ_AGENT, "org.bluez.Agent1", "RequestConfirmation",
        GLib.Variant("(ou)", (ADAPTER, 222222)),
    ))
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
    # of the rows it shows again. The checks below start once it has, so that a read after
    # them sees the popover they leave, not the one the power switch is still replacing (#1580).
    check(
        "the popover shows the devices again",
        wait_for(lambda: buttons(app, Atspi, "Headphones, connected"), 5),
    )

    check("the bar leaves the adapter bondable, as bluetoothd made it", adapter("Pairable") is True)

    close_popover(app, Atspi, "Bluetooth")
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
    names = bar_names(bus, pid)
    if not check("the bar is on the private system bus", bool(names)):
        return 1
    # `bar`: the bar's connections, which the network section reads again once the models are
    # up. `spawned`: the services a section restarts, stopped here; bar_session.py stops the rest.
    context = SimpleNamespace(app=app, Atspi=Atspi, bus=bus, bar=names, pid=pid, spawned=[])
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
    if failures:
        print(f"bar-modules-e2e: {len(failures)} failed", file=sys.stderr)
        return 1
    print("bar-modules-e2e: every check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
