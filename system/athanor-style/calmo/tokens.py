"""Loads tokens.toml and resolves each variant to concrete colours."""
import colorsys
import tomllib
from pathlib import Path

from color import FOREGROUND_STEP, contrast, foreground, from_hex, from_oklab, quantize, resolve, to_hex, to_oklab

HERE = Path(__file__).resolve().parent
VARIANTS = ("light", "dark", "light-hc", "dark-hc")
# The surfaces the accent's foreground is drawn on, and must reach 3:1 against (#571).
SURFACES = ("surf", "surf2", "bar", "chip")
WHITE = from_hex("#ffffff")


def load(path=HERE / "tokens.toml"):
    with open(path, "rb") as handle:
        return tomllib.load(handle)


def on_accent(tokens, accent):
    """The text on `accent` (VL3): white when it reaches 4.5:1, otherwise the dark variant's
    `acc_ink`, as appearance.rs `on_accent` chooses it at run time."""
    if contrast(accent, WHITE) >= 4.5:
        return WHITE
    return quantize(colors(tokens, "dark")["acc_ink"])


def fill(tokens, accent):
    """The accent as the fill of a control, under its text: the accent itself, unless neither
    ink reaches 4.5:1 on it; then its OKLab lightness is lowered in steps until white does.
    Of libadwaita's nine presets only red (#e62d42) is darkened, to #e2283f (maintainer
    decision, 2026-10-17, #571). appearance.rs `fill` is the same rule."""
    dark_ink = quantize(colors(tokens, "dark")["acc_ink"])
    if max(contrast(accent, WHITE), contrast(accent, dark_ink)) >= 4.5:
        return accent
    lightness, a, b = to_oklab(accent)
    for step in range(1, round(1 / FOREGROUND_STEP) + 1):
        candidate = from_hex(to_hex(from_oklab((lightness - step * FOREGROUND_STEP, a, b))))
        if contrast(candidate, WHITE) >= 4.5:
            return candidate
    raise ValueError(f"no lightness of {to_hex(accent)} carries white text at 4.5:1")


def colors(tokens, variant, accent=None):
    """{name: (r, g, b, a)} for one variant, with `inherits` applied. `accent`, an opaque
    colour, replaces the variant's `acc` (through `fill`) and `acc_ink`, as a preset does at
    run time (appearance.rs `accent_css`). `acc_fg`, the accent drawn as a line, a ring, an
    indicator or a thin fill, is derived from `acc` (color.foreground)."""
    section = tokens["variant"][variant]
    specs = {}
    if "inherits" in section:
        specs.update(tokens["variant"][section["inherits"]]["color"])
    specs.update(section.get("color", {}))
    hue, saturation = tokens["accent"]["hue"], tokens["accent"]["saturation"]
    palette = {name: resolve(spec, hue, saturation) for name, spec in specs.items()}
    if accent is not None:
        palette["acc"] = fill(tokens, accent)
        palette["acc_ink"] = on_accent(tokens, palette["acc"])
    if "acc" in palette:
        dark = variant.startswith("dark")
        # Against the surfaces as the sheets carry them and appearance.rs reads them: 8 bits.
        surfaces = [quantize(palette[n]) for n in SURFACES]
        palette["acc_fg"] = foreground(palette["acc"], surfaces, dark)
    return palette


def shipped_colours(tokens, variant):
    """The palette a variant ships (#1911): the factory accent of `[sal.accent]` outside high
    contrast, and the variant's own `acc` in the high-contrast variants, which draw no preset
    (appearance.rs `accent_css`). The contrast check, the stylesheets and the toolkit's theme
    all take their palettes from here. The factory accent is purple unless `[sal.accent]` names
    another; tokens without presets ship their own."""
    name = shipped_accent(tokens, variant)
    return colors(tokens, variant, None if name is None else presets(tokens)[name])


def shipped_accent(tokens, variant):
    """The name of the preset `shipped_colours` tints `variant` on, or None for its own `acc`."""
    if not presets(tokens) or variant.endswith("-hc"):
        return None
    return tokens.get("sal", {}).get("accent", {}).get("factory", "purple")


def presets(tokens):
    """{name: colour} of libadwaita's nine accent presets."""
    return {name: from_hex(spec) for name, spec in tokens["accent"].get("presets", {}).items()}


def sal(tokens):
    """`tokens` as the toolkit's theme reads them (doc_visual_language.md VL10): `[accent]`'s
    hue and saturation, on which the neutrals are tinted, are the HSL hue and saturation of
    `[sal.accent] factory`, one of the presets, rounded as the tokens write them."""
    r, g, b, _ = presets(tokens)[tokens["sal"]["accent"]["factory"]]
    hue, _, saturation = colorsys.rgb_to_hls(r, g, b)
    accent = {**tokens["accent"], "hue": round(hue * 360), "saturation": round(saturation * 100)}
    return {**tokens, "accent": accent}
