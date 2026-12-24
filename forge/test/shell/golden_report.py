#!/usr/bin/python3
"""golden_report.py surfaces | report [--since EPOCH] [--elapsed SECONDS] [surface...]

The own compositor's captures against cosmic-comp's goldens (doc_own_stack.md, OS9). `report`
reads the captures `rig.sh golden-report` left in --out, counts for every case the pixels that
differ from its golden (compare.py's measure and tolerance) and writes golden-report.md: per
case the count and the explanation from golden/athanor-differences.toml, or `unexplained`.
It fails on a difference without an explanation, on an explanation without a difference (a
cause that was fixed, or never held), and on an explanation without a cause or an issue, so a
difference never passes as tolerated noise. A case may have several explanations, one per cause.
An explanation may bound its difference: `regions`, rectangles [x, y, width, height] in capture
pixels, and `pixels`, the most differing pixels its regions hold. A case whose explanations are
bounded fails on more differing pixels outside every region of its explanations than the case's
tolerance (compare.py's, as for an unbounded case), on an explanation whose regions hold more than
its `pixels`, and on one whose regions hold none. Either every
explanation of a case is bounded or none is, and those of BOUNDED_ISSUES are.
A count cannot tell a moved panel from one that lost a control, so a case explained by an issue
of OWN_ISSUES must also match, within the case's tolerance, golden/own/<surface>/<case>.png: its
capture under athanor-sulphur, copied from --out after `rig.sh surface` and looked at.
A differing case that draws a control decision 28 hides under the own compositor names it with
that control's cause and issue (HIDDEN), and no case names a control it does not draw.

`surfaces` prints the surfaces the report runs: every one of cases.SURFACES except the
toolkit's and the polkit agent's, and the layout cases. The greeter's twelve cases run in the rig's
headless session as a rig unit (rig-privileged-clients), not in the greeter's mode (OS21).
"""

import argparse
import re
import subprocess
import sys
import tomllib
from collections import namedtuple
from pathlib import Path

import cases
import compare

HERE = Path(__file__).resolve().parent
GOLDEN = HERE / "golden"
EXPLANATIONS = GOLDEN / "athanor-differences.toml"
OWN = GOLDEN / "own"
# The toolkit's surfaces have no cosmic-comp golden to match: OS10 compares them with the GTK twin.
# The polkit agent's dialog is Sal's alone, with no GTK twin: its goldens are its own first run under
# athanor-sulphur (`rig.sh surface polkit-agent`), and so are the lock's (`rig.sh surface lock`
# and `lock-menu`), the application library's (`rig.sh surface library`) and every Settings
# surface's (`rig.sh surface settings-<page>`, toolkit()).
TOOLKIT = ("toolkit-chooser", "polkit-agent", "lock", "lock-menu", "library")
# What the compositor logs when it closes a layer surface its client has no grant for (src/layer.rs).
CLOSED = "not granted them was closed"

# doc_own_stack.md, decision 28: the controls the shell hides under the own compositor until their
# replacement comes, each with the cause its entries name and the issue that tracks its return
# (`"bar-workspaces": ("<cause>", <issue>)`, a control of drawn()). None is hidden since the
# bar's workspaces module and the dock's workspaces button came back with the overview
# (doc_overview.md OV33, #835).
HIDDEN = {}
# The accessible name of each control of HIDDEN that a screen reader's references hold, by
# language (`{"en": ..., "it": ...}`): atspi_compare.py and orca_compare.py exempt it under the
# own compositor (decision 28 item 3).
NAMES = {}
# rig.sh capture_bar: the bar surfaces that run the bar preset; every other one runs float. The
# bar surfaces run the bar alone, the dock surface the dock alone.
BAR_PRESET_SURFACES = ("bar", "bar-shield")
LAYOUTS = {case.tag: case for case in cases.layout_cases()}

# differing is None when there is no capture to compare. bounds, for a case whose explanations are
# bounded, is (the pixels outside every region, their bounding box as WxH+X+Y, the pixels inside
# the regions of each explanation in their order), and None when nothing measured them. own is the
# pixels that differ from the case's reference in OWN, None when none was compared.
Result = namedtuple("Result", "surface case differing allowed closed bounds own", defaults=(None, None))
# The issues whose explanations bound their difference: a capture waived whole hid a regression
# in the bar's workspaces module drawn beside them (#2133, the audit of #1588).
BOUNDED_ISSUES = (136, 737, 744, 918, 1994, 2128, 2129, 2130, 2131)
# The issues whose regions cover most of a panel (the audit of #2197).
OWN_ISSUES = (136, 1994, 2129, 2130)


def toolkit(surface):
    return surface in TOOLKIT or surface.startswith("settings-")


def surfaces():
    return [s for s in cases.SURFACES if not toolkit(s)] + ["layout"]


def expected(wanted):
    """(surface, tag) of every case of the surfaces, in the order of cases.py."""
    found = []
    for surface in wanted:
        if surface == "layout":
            found += [(surface, case.tag) for case in cases.layout_cases()]
        else:
            found += [(surface, case.tag) for case in cases.surface_cases(surface)]
    return found


def differs(result):
    return result.differing is not None and not compare.verdict(result.differing, result.allowed)


def drawn(preset, dock):
    """The controls HIDDEN may name that a bar running `preset` (None: no bar) and a dock set to
    `dock` draw under cosmic-comp, by the presets of doc_bar.md BR7 (workspaces under float and
    minimal) and the dock setting of doc_shell.md SH7 (its buttons only on a visible dock)."""
    controls = set()
    if preset in ("float", "minimal"):
        controls.add("bar-workspaces")
    if dock == "visible":
        controls.add("dock-workspaces")
    return controls


def hidden(surface, case):
    """The controls of HIDDEN the case draws under cosmic-comp (drawn)."""
    if surface == "layout":
        layout = LAYOUTS.get(case)
        if layout is None:
            return set()
        preset, dock = layout.preset, layout.dock
    elif surface == "bar" or surface.startswith("bar-"):
        preset, dock = ("bar" if surface in BAR_PRESET_SURFACES else "float"), "-"
    elif surface == "dock":
        preset, dock = None, "visible"
    else:
        return set()
    return drawn(preset, dock) & HIDDEN.keys()


def exemptions(preset, dock, lang):
    """{accessible name: (cause, issue)} of the controls decision 28 hides in a screen reader's
    scene, a bar running `preset` and a dock set to `dock` (drawn), in `lang` (NAMES)."""
    return {NAMES[c][lang]: HIDDEN[c] for c in sorted(drawn(preset, dock)) if c in NAMES}


def check_hidden(results, by_case):
    """What is wrong with the entries of the controls decision 28 hides."""
    problems, issues = [], dict(HIDDEN.values())
    for r in results:
        drawn = {HIDDEN[control] for control in hidden(r.surface, r.case)}
        named = {(e.get("cause"), e.get("issue")) for e in by_case.get(r.case, []) if e.get("cause") in issues}
        if differs(r):
            problems += [
                f'{r.case}: draws a control decision 28 hides, and no entry names "{cause}" (#{issue})'
                for cause, issue in sorted(drawn - named)
            ]
        problems += [
            f'{r.case}: names "{cause}" (#{issue}), but the case does not draw that control, or its issue is #{issues[cause]}'
            for cause, issue in sorted(named - drawn, key=str)
        ]
    return problems


def valid_rect(rect):
    return (
        isinstance(rect, list)
        and len(rect) == 4
        and all(isinstance(v, int) and not isinstance(v, bool) for v in rect)
        and rect[0] >= 0
        and rect[1] >= 0
        and rect[2] >= 1
        and rect[3] >= 1
    )


def bounded(entry):
    """Whether the explanation carries a well-formed bound."""
    regions, pixels = entry.get("regions"), entry.get("pixels")
    return (
        isinstance(regions, list)
        and bool(regions)
        and all(valid_rect(r) for r in regions)
        and isinstance(pixels, int)
        and not isinstance(pixels, bool)
        and pixels >= 1
    )


def check_explanations(explanations):
    """The explanations by case, and what is wrong with their form."""
    by_case, problems = {}, []
    for entry in explanations:
        case = entry.get("case")
        if not isinstance(case, str) or not case:
            problems.append("an explanation has no case")
            continue
        cause, issue = entry.get("cause"), entry.get("issue")
        if any(e.get("cause") == cause for e in by_case.get(case, [])):
            problems.append(f"{case}: the cause is explained twice")
            continue
        by_case.setdefault(case, []).append(entry)
        if not isinstance(cause, str) or not cause.strip():
            problems.append(f"{case}: the explanation has no cause")
        if not isinstance(issue, int) or isinstance(issue, bool) or issue < 1:
            problems.append(f"{case}: the explanation names no issue (a number from 1)")
        if ("regions" in entry or "pixels" in entry) and not bounded(entry):
            problems.append(
                f"{case}: a bound takes regions, rectangles [x, y, width, height] from 1 px, and pixels, a number from 1"
            )
        elif issue in BOUNDED_ISSUES and not bounded(entry):
            problems.append(f"{case}: an explanation of #{issue} bounds its difference with regions and pixels")
    problems += [
        f"{case}: bound every explanation of the case or none"
        for case, entries in by_case.items()
        if len({bounded(e) for e in entries}) > 1
    ]
    return by_case, problems


def check_bounds(r, entries):
    """What is wrong with a differing case against the bounds of its explanations."""
    if not all(bounded(e) for e in entries):
        return []
    if r.bounds is None:
        return [f"{r.case}: its explanations are bounded, and nothing measured its pixels against them"]
    outside, box, inside = r.bounds
    found = []
    # Outside its regions a bounded case keeps the tolerance an unbounded one has, compare.py's.
    if outside > r.allowed:
        found.append(
            f"{r.case}: {outside} pixel(s) differ outside every region of its explanations (tolerance {r.allowed}), within {box}"
        )
    for e, n in zip(entries, inside):
        named = f'"{e.get("cause")}" (#{e.get("issue")})'
        if n == 0:
            found.append(f"{r.case}: explained, but nothing differs in the regions of {named}; remove the entry")
        elif n > e["pixels"]:
            found.append(f"{r.case}: {n} pixel(s) differ in the regions of {named}, over its {e['pixels']}")
    return found


def has_own(entries):
    return any(e.get("issue") in OWN_ISSUES for e in entries)


def check_own(r):
    """What is wrong with a case of OWN_ISSUES against its reference in OWN."""
    if r.own is None:
        return [f"{r.case}: no reference golden/own/{r.surface}/{r.case}.png was compared"]
    if not compare.verdict(r.own, r.allowed):
        return [f"{r.case}: {r.own} pixel(s) differ from golden/own/{r.surface}/{r.case}.png (tolerance {r.allowed})"]
    return []


def report(results, explanations):
    """The report's text and its problems; pure."""
    by_case, problems = check_explanations(explanations)
    problems += check_hidden(results, by_case)
    rows, differing, explained = [], 0, 0
    for r in results:
        if r.differing is None:
            problems.append(f"{r.case}: no capture to compare")
            note, count = "no capture", "-"
        else:
            count = str(r.differing)
            if has_own(by_case.get(r.case, [])):
                problems += check_own(r)
            if differs(r):
                differing += 1
                if r.case in by_case:
                    explained += 1
                    problems += check_bounds(r, by_case[r.case])
                    note = "; ".join(
                        f"{e.get('cause', '')} (#{e.get('issue', '?')})" for e in by_case[r.case]
                    )
                else:
                    problems.append(
                        f"{r.case}: {r.differing} pixel(s) differ (tolerance {r.allowed}) and nothing explains it"
                    )
                    note = "unexplained"
            else:
                note = ""
                if r.case in by_case:
                    problems.append(
                        f"{r.case}: explained, but {r.differing} pixel(s) differ (tolerance {r.allowed}); remove the entry"
                    )
        if r.closed:
            problems.append(f"{r.case}: the compositor closed the surface (no allow-list line for it)")
        closed = "closed" if r.closed else ""
        rows.append(f"| {r.case} | {count} | {r.allowed} | {closed} | {note.replace('|', '/')} |")
    known = {r.case for r in results}
    problems += [
        f"{case}: explains a case this report does not run" for case in by_case if case not in known
    ]
    lines = [
        "# Golden report: athanor-sulphur against cosmic-comp's goldens",
        "",
        f"{len(results)} cases, {differing} differing, {explained} explained, {len(problems)} problem(s).",
        "",
    ]
    if problems:
        lines += ["## Problems", ""] + [f"- {p}" for p in problems] + [""]
    lines += [
        "## Cases",
        "",
        "| case | pixels differing | tolerance | surface closed | explanation |",
        "| --- | ---: | ---: | --- | --- |",
    ] + rows
    return "\n".join(lines) + "\n", problems


def magick(*args):
    run = subprocess.run(["magick", *map(str, args)], capture_output=True, text=True, check=False)
    if run.returncode != 0:
        raise RuntimeError(run.stderr.strip())
    return run.stdout


def blacked(rects):
    """The ImageMagick operations that fill `rects` with black."""
    ops = ["-fill", "black"]
    for x, y, w, h in rects:
        ops += ["-draw", f"rectangle {x},{y} {x + w - 1},{y + h - 1}"]
    return ops


def white(mask, *ops):
    """The white pixels of `mask` after the operations `ops`, counted as compare.py counts them."""
    # -draw adds an alpha channel, which fx:mean would average in.
    return compare.parse_count(magick(mask, *ops, "-alpha", "off", "-format", "%[fx:round(mean*w*h)]", "info:"))


def measure_bounds(mask, entries):
    """Result.bounds of the difference mask `mask` against the bounded explanations `entries`."""
    every = [rect for e in entries for rect in e["regions"]]
    outside, box = white(mask, *blacked(every)), ""
    if outside:
        # A black border keeps a difference on the frame's edge from being taken for background.
        found = magick(mask, *blacked(every), "-alpha", "off", "-bordercolor", "black", "-border", "1", "-format", "%@", "info:")
        w, h, x, y = map(int, re.fullmatch(r"(\d+)x(\d+)\+(-?\d+)\+(-?\d+)", found.strip()).groups())
        box = f"{w}x{h}+{x - 1}+{y - 1}"
    total = white(mask)
    return outside, box, tuple(total - white(mask, *blacked(e["regions"])) for e in entries)


def measure(out, wanted, since, by_case=None):
    """The results of the cases of `wanted`, measuring the bounds of the explanations of
    `by_case` (check_explanations) that are bounded."""
    results = []
    for surface, tag in expected(wanted):
        golden = GOLDEN / surface / f"{tag}.png"
        if not golden.exists():
            sys.exit(f"golden_report.py: no golden image {golden}")
        actual = out / f"{tag}.png"
        allowed = compare.tolerance(golden.parent, tag)
        count = bounds = own = None
        entries = (by_case or {}).get(tag, [])
        # An image older than the run is a capture of an earlier one.
        if actual.exists() and actual.stat().st_mtime >= since:
            try:
                diff = out / f"{tag}-diff.png"
                count = compare.differing_pixels(golden, actual, diff)
                if entries and all(bounded(e) for e in entries):
                    bounds = measure_bounds(diff, entries)
                reference = OWN / surface / f"{tag}.png"
                if has_own(entries) and reference.exists():
                    own = compare.differing_pixels(reference, actual, out / f"{tag}-own-diff.png")
            except RuntimeError as error:
                print(f"golden_report.py: {tag}: {error}", file=sys.stderr)
        log = out / f"{tag}-compositor.log"
        # A log older than the run is the log of an earlier one.
        closed = (
            log.exists()
            and log.stat().st_mtime >= since
            and CLOSED in log.read_text(encoding="utf-8", errors="replace")
        )
        results.append(Result(surface, tag, count, allowed, closed, bounds, own))
    return results


def main(argv):
    parser = argparse.ArgumentParser(prog="golden_report.py", description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("surfaces")
    run = sub.add_parser("report")
    run.add_argument("--out", type=Path, default=Path("/out"))
    run.add_argument("--explanations", type=Path, default=EXPLANATIONS)
    run.add_argument("--since", type=float, default=0.0)
    run.add_argument("--elapsed", type=int)
    run.add_argument("surface", nargs="*")
    args = parser.parse_args(argv)
    if args.command == "surfaces":
        print("\n".join(surfaces()))
        return 0
    wanted = args.surface or surfaces()
    unknown = [s for s in wanted if s not in surfaces()]
    if unknown:
        print(f"golden_report.py: not a surface of the report: {' '.join(unknown)}", file=sys.stderr)
        return 2
    explanations = tomllib.loads(args.explanations.read_text(encoding="utf-8")).get("difference", [])
    results = measure(args.out, wanted, args.since, check_explanations(explanations)[0])
    if args.surface:
        # A run of some surfaces judges only the explanations of its own cases.
        ran = {r.case for r in results}
        explanations = [e for e in explanations if e.get("case") in ran]
    text, problems = report(results, explanations)
    if args.elapsed is not None:
        text += f"\nWall time: {args.elapsed // 60} min {args.elapsed % 60} s.\n"
    (args.out / "golden-report.md").write_text(text, encoding="utf-8")
    for problem in problems:
        print(f"FAIL {problem}", file=sys.stderr)
    print(text.split("\n\n")[1])
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
