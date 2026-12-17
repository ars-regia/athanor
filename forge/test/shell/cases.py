#!/usr/bin/python3
"""The cases of doc_shell.md, SH13.

Surfaces: scale {1.0, 1.5} x theme {light, dark} x text {English, German for length, a
right-to-left pseudo-locale}. Layouts: the 27 cases of SH13 over the 14 layouts of SH7.

    cases.py <surface>              tag, variant, scale, locale, catalog (tab-separated)
    cases.py layout --outputs N     tag, preset, panel, dock, scale, width, height (tab-separated)
    cases.py toolkit-gallery        tag, variant, scale, locale, catalog, page, direction (tab-separated);
    cases.py gtk-gallery            every page of the gallery at both scales, left to right and right to left
    cases.py gallery-pages          page, Tabs of its walk (tab-separated)
    cases.py control-center-pages   page, interactive widgets, Tabs of its walk (tab-separated)
"""

import sys
from collections import namedtuple
from itertools import product

Case = namedtuple("Case", "tag variant scale locale catalog")
LayoutCase = namedtuple(
    "LayoutCase", "tag preset panel dock outputs scale width height"
)

# short name -> (LC_ALL, catalog handed to ATHANOR_I18N_CATALOG). Our own strings come
# from the catalog file, read by athanor-i18n, whatever the process locale is; LC_ALL
# gives the case its date and GTK's own strings. English is the message ids: no catalog.
# German and the right-to-left pseudo-language are catalogs of the test; the product
# ships it and en. The pseudo-language declares "Language: ar", which is what makes the
# greeter mirror.
LOCALES = {
    "en": ("en_US.UTF-8", "-"),
    "de": ("de_DE.UTF-8", "de.mo"),
    "rtl": ("ar_EG.UTF-8", "rtl.mo"),
}
SURFACES = {
    "greeter": {"variants": ("light", "dark"), "scales": ("1.0", "1.5")},
    "chooser": {"variants": ("light", "dark"), "scales": ("1.0", "1.5")},
    # doc_bar.md, BR9: the bar, and the popovers of power, input source, calendar,
    # accessibility and tiling; the notification popups, the notification list and a
    # tray menu (2b.3); the popovers of network, Bluetooth, audio and battery (2b.4); and
    # the shield's sheet (2b.5).
    **{
        surface: {"variants": ("light", "dark"), "scales": ("1.0", "1.5")}
        for surface in (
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
    },
    # doc_bar.md, BR9: the dock (2c), vertical beside a bottom panel.
    "dock": {"variants": ("light", "dark"), "scales": ("1.0", "1.5")},
    # doc_launcher.md, LA11: the launcher with a query and its preview (plan 3a), and the
    # library on All (plan 3b).
    "launcher": {"variants": ("light", "dark"), "scales": ("1.0", "1.5")},
    "library": {"variants": ("light", "dark"), "scales": ("1.0", "1.5")},
    # doc_control_center.md, CC13: the panel with every tile its fixtures provide, and the
    # detail pages it has (CC5), against the same fixtures.
    **{
        surface: {"variants": ("light", "dark"), "scales": ("1.0", "1.5")}
        for surface in (
            "control-center",
            "control-center-network",
            "control-center-bluetooth",
            "control-center-audio",
            "control-center-battery",
        )
    },
    # doc_own_stack.md, C1 task 1 and T1 task 4: athanor-sal's chooser under
    # athanor-sulphur, in the GTK chooser's catalogs. The toolkit has no dark theme yet:
    # one variant.
    "toolkit-chooser": {"variants": ("light",), "scales": ("1.0", "1.5")},
    # doc_lock_and_prompts.md, LP11 and LP18 step 5: the polkit agent's dialog. It takes Sal's
    # own theme, not the user's (LP14), and Sal has no dark theme yet: one variant.
    "polkit-agent": {"variants": ("light",), "scales": ("1.0", "1.5")},
    # doc_settings.md SE18 and SE25: Settings on its Accessibility page, in the user's four
    # variants, read from GSettings when the window opens.
    "settings-accessibility": {
        "variants": ("light", "dark", "hc-light", "hc-dark"),
        "scales": ("1.0", "1.5"),
    },
    # doc_settings.md SE15 and SE25: Settings on its Keyboard page, against the seed of
    # seed_settings (two layouts, one binding of the user's), and the two states of its shortcut
    # capture, which settings_show.py drives: recording, and the refusal of Super+J.
    "settings-keyboard": {
        "variants": ("light", "dark", "hc-light", "hc-dark"),
        "scales": ("1.0", "1.5"),
    },
    "settings-keyboard-recording": {
        "variants": ("light", "dark", "hc-light", "hc-dark"),
        "scales": ("1.0", "1.5"),
    },
    "settings-keyboard-refused": {
        "variants": ("light", "dark", "hc-light", "hc-dark"),
        "scales": ("1.0", "1.5"),
    },
    # doc_settings.md SE16 and SE25: Settings on its Mouse and Touchpad page, with no input.toml,
    # so every row shows the value the compositor applies.
    "settings-mouse": {
        "variants": ("light", "dark", "hc-light", "hc-dark"),
        "scales": ("1.0", "1.5"),
    },
    # doc_lock_and_prompts.md, LP6 and LP14: the lock in the user's four variants, read from
    # GSettings at each lock, over the hearth or, in high contrast, a flat background.
    "lock": {"variants": ("light", "dark", "hc-light", "hc-dark"), "scales": ("1.0", "1.5")},
    # LP6, Accessibility: the same, with the menu Super+Alt+A opens; `rig.sh surface lock` runs
    # them after the lock's cases, their goldens in golden/lock/.
    "lock-menu": {"variants": ("light", "dark", "hc-light", "hc-dark"), "scales": ("1.0", "1.5")},
}

# doc_own_stack.md, OS10: the gallery, the toolkit's and its GTK twin, shows the same pages. Each
# page and the number of controls on it, insensitive ones left out as Tab skips them; a widget
# task adds its page here. Both galleries start a
# page with the focus on its toggle in the page row.
GALLERY_PAGES = {
    "buttons": 5,
    "choices": 4,
    "values": 1,
    # Sal's grid (doc_launcher.md LA7) and list are each one Tab stop; the GTK twin's FlowBox
    # and ListBox step Tab through their items by design (#1768).
    "lists": 3,
    "text": 1,
    "states": 1,
    # The calendar's five, then the time entries' hours and minutes, and the 12-hour one's AM/PM.
    "calendar": 10,
    "dialogs": 1,
    # Its menu, open at the start, takes the walk's Space and gives the focus back to its button,
    # one control past the page's toggle: the walk counts no control after it.
    "menus": 0,
    # doc_settings.md SL7: each output of the arrangement is a Tab stop.
    "outputs": 3,
}
# The pages whose walk starts on a control of the page, past the page row, so that its Tabs pass
# no page toggle: the menus page, whose menu takes the walk's Space and gives the focus back to its
# button.
GALLERY_WALKS_FROM_A_CONTROL = {"menus"}
GALLERIES = ("toolkit-gallery", "gtk-gallery")
# doc_control_center.md, CC13 and CC5: each page Show opens, against system_fixtures.py, with the
# interactive widgets of its tree (`rig.sh atspi control-center`, the minimum atspi_check.py asks)
# and the Tabs of its walk (`rig.sh orca control-center`): from the focus on its first control,
# one for each other control, and one more that comes back round to the first.
CONTROL_CENTER_PAGES = {
    "panel": (18, 18),
    "network": (7, 7),
    "bluetooth": (4, 4),
    "audio": (10, 10),
    "battery": (5, 5),
}
GalleryCase = namedtuple("GalleryCase", "tag variant scale locale catalog page direction")

# SH7: factory knobs per preset; "-" is "no dock knob" (the bar).
FACTORY = {
    "float": ("top", "visible"),
    "bar": ("bottom", "-"),
    "minimal": ("top", "none"),
}
PANELS = ("top", "bottom")
DOCKS = ("visible", "auto-hide", "none")
LANDSCAPE = (1920, 1080)
PORTRAIT = (1080, 1920)


def surface_cases(surface):
    spec = SURFACES[surface]
    locales = [(short, LOCALES[short]) for short in spec.get("locales", LOCALES)]
    return [
        Case(f"{surface}-{variant}-{scale}-{short}", variant, scale, locale, catalog)
        for variant, scale, (short, (locale, catalog)) in product(
            spec["variants"], spec["scales"], locales
        )
    ]


def gallery_cases(surface):
    """Every page in English at both scales, left to right then right to left. The direction is
    an argument of the gallery, not of the locale. The toolkit has no dark theme yet."""
    if surface not in GALLERIES:
        raise KeyError(surface)
    locale, catalog = LOCALES["en"]
    return [
        GalleryCase(
            f"{surface}-{page}-{scale}-{direction}",
            "light",
            scale,
            locale,
            catalog,
            page,
            direction,
        )
        for page, scale, direction in product(GALLERY_PAGES, ("1.0", "1.5"), ("ltr", "rtl"))
    ]


def gallery_walks():
    """Each page with the Tabs of its walk in Orca: one for each page toggle after the page's
    own and one for each control on it, from the focus on the page's toggle; from a control of
    the page, one for each control after it (GALLERY_WALKS_FROM_A_CONTROL)."""
    pages = list(GALLERY_PAGES)
    return [
        (page, (0 if page in GALLERY_WALKS_FROM_A_CONTROL else len(pages) - 1 - i) + GALLERY_PAGES[page])
        for i, page in enumerate(pages)
    ]


def all_layouts():
    """The 14 layouts of SH7, as (preset, panel, dock)."""
    return [
        (preset, panel, dock)
        for preset in FACTORY
        for panel in PANELS
        for dock in (("-",) if FACTORY[preset][1] == "-" else DOCKS)
    ]


def _case(preset, panel, dock, outputs, scale, size):
    shape = "port" if size[1] > size[0] else "land"
    knobs = f"{panel}" if dock == "-" else f"{panel}-{dock}"
    return LayoutCase(
        f"layout-{preset}-{knobs}-{outputs}o-{scale}-{shape}",
        preset,
        panel,
        dock,
        outputs,
        scale,
        *size,
    )


def layout_cases():
    factory = [(preset, *FACTORY[preset]) for preset in FACTORY]
    found = [
        _case(*layout, outputs, scale, LANDSCAPE)
        for layout, outputs, scale in product(factory, (1, 2), ("1.0", "1.5"))
    ]
    found += [
        _case(*layout, 1, "1.0", LANDSCAPE)
        for layout in all_layouts()
        if layout not in factory
    ]
    found += [
        _case(*layout, 1, "1.0", PORTRAIT)
        for layout in factory + [("float", "bottom", "visible")]
    ]
    return found


if __name__ == "__main__":
    args = sys.argv[1:]
    if (
        len(args) == 3
        and args[0] == "layout"
        and args[1] == "--outputs"
        and args[2] in ("1", "2")
    ):
        for case in layout_cases():
            if case.outputs == int(args[2]):
                print(
                    "\t".join(
                        [
                            case.tag,
                            case.preset,
                            case.panel,
                            case.dock,
                            case.scale,
                            str(case.width),
                            str(case.height),
                        ]
                    )
                )
        sys.exit(0)
    if len(args) == 1 and args[0] in GALLERIES:
        for case in gallery_cases(args[0]):
            print("\t".join(case))
        sys.exit(0)
    if args == ["control-center-pages"]:
        for page, (widgets, tabs) in CONTROL_CENTER_PAGES.items():
            print(f"{page}\t{widgets}\t{tabs}")
        sys.exit(0)
    if args == ["gallery-pages"]:
        for page, tabs in gallery_walks():
            print(f"{page}\t{tabs}")
        sys.exit(0)
    if len(args) != 1 or args[0] not in SURFACES:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    for case in surface_cases(args[0]):
        print("\t".join(case))
