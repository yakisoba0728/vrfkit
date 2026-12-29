"""Self-contained SVG for the six anonymous spatial panels."""

from __future__ import annotations

import math
from xml.etree.ElementTree import Element, SubElement, tostring

from ..core.errors import require
from ..core.privacy import unsigned
from .models import MapReport

PALETTE = ("#482878", "#3e4989", "#31688e", "#26828e", "#1f9e89", "#35b779", "#90d743", "#fde725")


def _text(parent, x, y, message, **options):
    element = SubElement(
        parent, "text", x=str(x), y=str(y), **{k.replace("_", "-"): v for k, v in options.items()}
    )
    element.text = str(message)


def _box(parent, x, y, w, h, color, **attrs):
    return SubElement(parent, "rect", x=str(x), y=str(y), width=str(w), height=str(h), fill=color, **attrs)


def _value(n):
    require(type(n) in (float, int) and math.isfinite(n))
    return n


def draw(report: MapReport, labels: dict, phases: tuple) -> str:
    layers = report["layers"]
    size = _value(report["bin_cm"])
    side, phase = report["side"], report["round_phase"]
    require(size > 0 and side in (None, "attack", "defense") and phase in (None, *phases))
    require(unsigned(report["rounds"]))
    cells = [c for name in labels for c in layers[name]["cells"]]
    xs = [_value(c["x"]) for c in cells] or [0]
    ys = [_value(c["y"]) for c in cells] or [0]
    left, top = min(xs), max(ys)
    width, height = max(xs) - left + 1, top - min(ys) + 1
    scale = min(304 / width, 250 / height, 32)

    def xy(x, y):
        return (176 + (x - left - width / 2) * scale, 182 + (top + 1 - y - height / 2) * scale)

    svg = Element(
        "svg",
        {
            "xmlns": "http://www.w3.org/2000/svg",
            "viewBox": "0 0 1120 850",
            "fill": "#d6e3ed",
            "font-family": "sans-serif",
            "font-size": "13",
        },
    )
    SubElement(svg, "title").text = "Spatial densities and round coverage"
    _box(svg, 0, 0, 1120, 850, "#090f19")
    _text(svg, 24, 39, "Spatial heatmaps", font_size="24", font_weight="bold")
    _text(
        svg,
        24,
        65,
        f"{report['rounds']} rounds / {size:g} cm cells / {side or 'both sides'} / {phase or 'all phases'}",
    )
    _text(svg, 649, 38, "Low")
    _text(svg, 970, 38, "Panel peak")
    for index, color in enumerate(PALETTE):
        _box(svg, 691 + index * 33, 25, 33, 14, color)
    SubElement(svg, "circle", cx="687", cy="60", r="6", stroke="#fff", fill="none")
    _text(svg, 702, 65, "Top cells")
    _text(svg, 970, 65, "+X right / +Y up")
    SubElement(svg, "path", d="M795 60h12 M801 54v12", stroke="#ffac96")
    _text(svg, 815, 65, "Opening centroid")
    for index, (name, title) in enumerate(labels.items()):
        layer = layers[name]
        require(all(unsigned(layer[k]) for k in ("located", "unlocated", "excluded")))
        require(all(unsigned(c["count"]) and c["count"] > 0 for c in layer["cells"]))
        peak = max((c["count"] for c in layer["cells"]), default=0)
        panel = SubElement(svg, "g", transform=f"translate({16 + index % 3 * 368} {87 + index // 3 * 378})")
        _box(panel, 0, 0, 352, 362, "#121e2d", rx="12")
        _text(panel, 18, 31, title, font_size="18", font_weight="bold")
        _text(panel, 333, 30, f"Peak {peak}", text_anchor="end")
        _box(panel, 14, 47, 324, 270, "#09121e", rx="5")
        _text(
            panel, 18, 344, " / ".join(f"{layer[key]} {key}" for key in ("located", "unlocated", "excluded"))
        )
        if not peak:
            _text(panel, 176, 182, "No located observations", text_anchor="middle")
        for cell in layer["cells"]:
            x, y = xy(cell["x"], cell["y"] + 1)
            color = PALETTE[(cell["count"] * len(PALETTE) - 1) // peak]
            rect = _box(panel, f"{x:.5f}", f"{y:.5f}", f"{scale:.5f}", f"{scale:.5f}", color)
            SubElement(rect, "title").text = str(cell["count"])
        for cell in layer["hotspots"]:
            x, y = xy(_value(cell["x"]) + 0.5, _value(cell["y"]) + 0.5)
            SubElement(
                panel,
                "circle",
                cx=f"{x:.4f}",
                cy=f"{y:.4f}",
                r=f"{max(4, scale * 0.68):.3f}",
                fill="none",
                stroke="#fff",
            )
        if name in ("first_blood", "first_death") and layer["centroid_cm"]:
            x, y = xy(*(_value(n) / size for n in layer["centroid_cm"]))
            SubElement(
                panel,
                "path",
                {
                    "transform": f"translate({x:.4f} {y:.4f})",
                    "d": "M-7 0h14 M0 -7v14",
                    "stroke": "#ffac96",
                    "stroke-width": "2",
                },
            )
    return tostring(svg, encoding="unicode") + "\n"
