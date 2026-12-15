#!/usr/bin/env python3
"""Generate the self-contained SVG diagrams used by the Blaze textbook."""

from pathlib import Path
from xml.sax.saxutils import escape


OUT = Path(__file__).resolve().parents[1] / "docs" / "book" / "assets"
BG = "#0f172a"
PANEL = "#172554"
PANEL_ALT = "#1e293b"
INK = "#f8fafc"
MUTED = "#cbd5e1"
CYAN = "#22d3ee"
AMBER = "#fbbf24"
GREEN = "#86efac"
LINE = "#64748b"


def start(width: int, height: int, title: str, description: str) -> str:
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-labelledby="title desc">'
        f'<title id="title">{escape(title)}</title>'
        f'<desc id="desc">{escape(description)}</desc>'
        f'<rect width="100%" height="100%" rx="24" fill="{BG}"/>'
    )


def label(x: int, y: int, text: str, size: int = 18, color: str = INK, weight: int = 500) -> str:
    return (
        f'<text x="{x}" y="{y}" fill="{color}" font-family="Inter,Segoe UI,Arial,sans-serif" '
        f'font-size="{size}" font-weight="{weight}">{escape(text)}</text>'
    )


def card(x: int, y: int, width: int, height: int, title: str, lines: list[str], accent: str = CYAN) -> str:
    parts = [
        f'<rect x="{x}" y="{y}" width="{width}" height="{height}" rx="16" '
        f'fill="{PANEL_ALT}" stroke="{accent}" stroke-width="2"/>',
        label(x + 18, y + 32, title, 17, accent, 700),
    ]
    for index, line in enumerate(lines):
        parts.append(label(x + 18, y + 62 + index * 24, line, 15, MUTED))
    return "".join(parts)


def arrow(x1: int, y1: int, x2: int, y2: int, color: str = AMBER, dashed: bool = False) -> str:
    dash = ' stroke-dasharray="7 7"' if dashed else ""
    return (
        f'<path d="M{x1} {y1} L{x2} {y2}" fill="none" stroke="{color}" stroke-width="3"'
        f'{dash} marker-end="url(#arrow)"/>'
    )


def defs() -> str:
    return (
        '<defs><marker id="arrow" markerWidth="10" markerHeight="10" refX="8" refY="5" '
        'orient="auto"><path d="M0 0 L10 5 L0 10 Z" fill="context-stroke"/></marker></defs>'
    )


def pipeline() -> str:
    s = start(1120, 620, "The Blaze pipeline", "Source is checked and then sent to one of four execution targets.")
    s += defs() + label(42, 48, "One source, several destinations", 24, INK, 700)
    s += card(42, 104, 190, 96, ".bl source", ["Your instructions"], AMBER)
    s += card(280, 104, 230, 96, "Front end", ["Lexer → parser", "→ type checker"], CYAN)
    s += arrow(232, 152, 280, 152)
    s += card(570, 84, 220, 100, "Bytecode VM", ["Run with blaze run"], GREEN)
    s += card(570, 206, 220, 100, "Native AOT", ["Build a native program"], AMBER)
    s += card(570, 328, 220, 100, "WebAssembly", ["Run in a browser"], CYAN)
    s += card(570, 450, 220, 100, "RP2040", ["Build Pico firmware"], GREEN)
    s += arrow(510, 152, 550, 152)
    s += '<path d="M550 152 V500" fill="none" stroke="#64748b" stroke-width="3"/>'
    for y in (134, 256, 378, 500):
        s += arrow(550, y, 570, y, CYAN)
    s += label(834, 148, "Same language", 18, INK, 700)
    s += label(834, 178, "Different targets", 18, MUTED)
    s += label(834, 208, "Different capabilities", 18, MUTED)
    return s + "</svg>"


def variable_boxes() -> str:
    s = start(1000, 390, "Variables as labeled boxes", "Names label stored values of several basic types.")
    s += label(38, 48, "A name is a label for a value", 24, INK, 700)
    values = [
        ("visits", "3", "int", AMBER),
        ("price", "2.5", "float", CYAN),
        ("name", '"Mira"', "str", GREEN),
        ("ready", "true", "bool", "#c4b5fd"),
    ]
    for i, (name, value, kind, color) in enumerate(values):
        x = 38 + i * 238
        s += f'<rect x="{x}" y="104" width="210" height="196" rx="18" fill="{PANEL_ALT}" stroke="{color}" stroke-width="2"/>'
        s += label(x + 18, 142, name, 20, color, 700)
        s += f'<rect x="{x + 18}" y="164" width="174" height="76" rx="12" fill="{BG}" stroke="{LINE}"/>'
        s += label(x + 35, 211, value, 23)
        s += label(x + 18, 274, kind, 16, MUTED)
    s += label(38, 352, "Assignment changes the value associated with a name.", 17, MUTED)
    return s + "</svg>"


def decisions() -> str:
    s = start(1040, 500, "Decision tree", "An if and elif chain selects one matching path; otherwise uses the else path.")
    s += defs() + label(38, 48, "One condition chooses the next path", 24, INK, 700)
    s += '<path d="M506 82 L602 150 L506 218 L410 150 Z" fill="#172554" stroke="#22d3ee" stroke-width="2"/>'
    s += label(470, 145, "ready?", 18, INK, 700)
    s += card(70, 302, 240, 90, "if true", ["Take the ready path"], GREEN)
    s += '<path d="M410 150 H190 V302" fill="none" stroke="#86efac" stroke-width="3" marker-end="url(#arrow)"/>'
    s += label(282, 137, "yes", 15, GREEN)
    s += '<path d="M602 150 H830 V228" fill="none" stroke="#fbbf24" stroke-width="3" marker-end="url(#arrow)"/>'
    s += label(706, 137, "no", 15, AMBER)
    s += '<path d="M830 228 L912 286 L830 344 L748 286 Z" fill="#172554" stroke="#fbbf24" stroke-width="2"/>'
    s += label(775, 280, "waiting?", 17, INK, 700)
    s += card(680, 412, 150, 72, "elif true", ["Wait"], CYAN)
    s += card(860, 412, 150, 72, "else", ["Fallback"], AMBER)
    s += '<path d="M830 344 L755 412" fill="none" stroke="#22d3ee" stroke-width="3" marker-end="url(#arrow)"/>'
    s += '<path d="M830 344 L935 412" fill="none" stroke="#fbbf24" stroke-width="3" marker-end="url(#arrow)"/>'
    return s + "</svg>"


def loops() -> str:
    s = start(1080, 470, "Loop cycles", "A while loop checks a condition; a for loop takes the next item until exhausted.")
    s += defs() + label(38, 48, "Two ways to repeat work", 24, INK, 700)
    s += card(60, 110, 340, 90, "while condition", ["Ask before every pass"], CYAN)
    s += card(60, 286, 340, 90, "for item in range(...)", ["Take the next value"], AMBER)
    s += card(700, 196, 260, 100, "Loop body", ["Do one small job"], GREEN)
    s += arrow(400, 155, 700, 220, CYAN)
    s += '<path d="M960 220 H1000 V84 H230 V110" fill="none" stroke="#22d3ee" stroke-width="3" marker-end="url(#arrow)"/>'
    s += arrow(400, 330, 700, 270, AMBER)
    s += '<path d="M960 270 H1000 V402 H230 V376" fill="none" stroke="#fbbf24" stroke-width="3" marker-end="url(#arrow)"/>'
    s += label(480, 444, "Stop when the condition is false or the values run out.", 17, MUTED)
    return s + "</svg>"


def list_indexes() -> str:
    s = start(1120, 430, "List indexes and slices", "A list uses zero-based indexes, negative indexes from the end, and half-open slices.")
    s += label(38, 48, "One list, several useful views", 24, INK, 700)
    values = ["red", "green", "blue", "gold", "violet"]
    for i, value in enumerate(values):
        x = 54 + i * 202
        s += f'<rect x="{x}" y="112" width="174" height="90" rx="12" fill="{PANEL_ALT}" stroke="{CYAN if i == 1 else LINE}" stroke-width="2"/>'
        s += label(x + 18, 151, value, 17)
        s += label(x + 74, 185, str(i), 15, CYAN, 700)
    s += label(54, 248, "items[1]", 16, CYAN, 700)
    s += label(54, 276, "items[-1] → violet", 16, AMBER, 600)
    s += '<rect x="256" y="292" width="376" height="42" rx="10" fill="#164e63" stroke="#22d3ee" stroke-width="2"/>'
    s += label(274, 320, "items[1:3] → green, blue", 16)
    s += label(54, 386, "Slice start is included; stop is excluded.", 17, MUTED)
    s += label(660, 386, "Negative indexes count backward from the end.", 17, MUTED)
    return s + "</svg>"


def stack_heap() -> str:
    s = start(1120, 550, "Stack, heap, and reference counting", "A stack local can point to a heap list; aliases share it until references are gone.")
    s += defs() + label(38, 48, "Names live in call frames; containers can be shared", 24, INK, 700)
    s += '<rect x="60" y="100" width="320" height="360" rx="18" fill="#1e293b" stroke="#22d3ee" stroke-width="2"/>'
    s += label(86, 136, "CALL STACK", 18, CYAN, 700)
    s += card(92, 176, 230, 84, "frame: main", ["items → address"], CYAN)
    s += card(92, 292, 230, 84, "frame: helper", ["alias → address"], CYAN)
    s += '<rect x="610" y="140" width="390" height="270" rx="20" fill="#172554" stroke="#fbbf24" stroke-width="2"/>'
    s += label(640, 180, "HEAP", 19, AMBER, 700)
    s += card(670, 220, 260, 118, "list object", ["[4, 8, 15]", "reference count: 2"], AMBER)
    s += arrow(322, 218, 670, 258, CYAN)
    s += arrow(322, 334, 670, 298, GREEN)
    s += label(430, 458, "When references disappear, owned storage can be reclaimed.", 17, MUTED)
    return s + "</svg>"


def channels() -> str:
    s = start(1120, 470, "Cooperative tasks and channels", "Producer and consumer tasks exchange messages through a bounded channel.")
    s += defs() + label(38, 48, "Tasks take turns at await points", 24, INK, 700)
    s += card(60, 154, 250, 118, "Producer task", ["await chan_send", '"hello"'], AMBER)
    s += card(434, 154, 250, 118, "Bounded channel", ["capacity: 2", "queued messages"], CYAN)
    s += card(810, 154, 250, 118, "Consumer task", ["await chan_recv", "process message"], GREEN)
    s += arrow(310, 214, 434, 214, AMBER)
    s += arrow(684, 214, 810, 214, GREEN)
    s += label(60, 452, "Ready tasks run until they wait; the event loop resumes tasks when data is ready.", 17, MUTED)
    s += '<path d="M930 302 C930 390 176 390 176 302" fill="none" stroke="#64748b" stroke-width="2" stroke-dasharray="8 8" marker-end="url(#arrow)"/>'
    s += label(462, 420, "event loop", 16, CYAN, 700)
    return s + "</svg>"


def wasm_bridge() -> str:
    s = start(1120, 450, "WebAssembly browser bridge", "Blaze emits a wasm module and JavaScript glue which can talk to browser APIs.")
    s += defs() + label(38, 48, "A portable module uses JavaScript as its browser bridge", 24, INK, 700)
    s += card(55, 146, 250, 116, "Blaze source", ["@wasm_export", "typed function"], AMBER)
    s += card(436, 94, 250, 92, "app.wasm", ["portable module"], CYAN)
    s += card(436, 216, 250, 92, "app.wasm.js", ["loader / glue"], GREEN)
    s += card(817, 146, 250, 116, "Browser", ["JavaScript", "DOM APIs"], "#c4b5fd")
    s += arrow(305, 176, 436, 140, AMBER)
    s += arrow(305, 220, 436, 260, GREEN)
    s += arrow(686, 140, 817, 176, CYAN)
    s += arrow(686, 260, 817, 220, GREEN)
    s += label(391, 372, "Exported functions cross the boundary; DOM access is provided by browser bindings.", 16, MUTED)
    return s + "</svg>"


def rp2040_mmio() -> str:
    s = start(1120, 490, "RP2040 GPIO memory-mapped I/O", "Freestanding Blaze code writes documented GPIO registers to control the onboard LED.")
    s += defs() + label(38, 48, "Firmware uses documented addresses—not ordinary variables", 24, INK, 700)
    s += card(52, 140, 250, 132, "Blaze firmware", ["# @freestanding", "unsafe volatile_write"], AMBER)
    s += card(430, 140, 260, 132, "GPIO register", ["SIO GPIO output", "set register"], CYAN)
    s += card(818, 140, 250, 132, "RP2040 hardware", ["GPIO 25", "onboard LED"], GREEN)
    s += arrow(302, 204, 430, 204, AMBER)
    s += arrow(690, 204, 818, 204, CYAN)
    s += label(52, 354, "1. Confirm the register map", 17, MUTED)
    s += label(392, 354, "2. Use the exact address and width", 17, MUTED)
    s += label(790, 354, "3. Build, flash, then observe", 17, MUTED)
    s += label(52, 428, "A wrong address or width can affect unrelated hardware; never guess register values.", 16, AMBER)
    return s + "</svg>"


DIAGRAMS = {
    "ch01-pipeline.svg": pipeline,
    "ch02-variables-boxes.svg": variable_boxes,
    "ch03-decision-tree.svg": decisions,
    "ch04-loop-cycle.svg": loops,
    "ch06-list-indexes.svg": list_indexes,
    "ch13-stack-heap-arc.svg": stack_heap,
    "ch14-aio-channels.svg": channels,
    "ch17-wasm-bridge.svg": wasm_bridge,
    "ch18-rp2040-mmio.svg": rp2040_mmio,
}


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for filename, render in DIAGRAMS.items():
        path = OUT / filename
        path.write_text(render() + "\n", encoding="utf-8")
        print(f"Wrote {path.relative_to(OUT.parents[1])}")
    print(f"Generated {len(DIAGRAMS)} SVG diagrams in {OUT}")


if __name__ == "__main__":
    main()
