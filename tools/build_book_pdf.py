#!/usr/bin/env python3
"""Build the print-ready Blaze textbook PDF with headless Chrome."""

from __future__ import annotations

import argparse
import html
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import quote

import markdown
from pygments import highlight
from pygments.formatters import HtmlFormatter
from pygments.lexer import RegexLexer
from pygments.token import Comment, Keyword, Name, Number, Operator, Punctuation, String, Text


ROOT = Path(__file__).resolve().parents[1]
BOOK = ROOT / "docs" / "book"
OUTPUT = BOOK / "Blaze-v1.5.0-Textbook.pdf"
CHROME = os.environ.get("CHROME", "google-chrome")
PDFTOTEXT = os.environ.get("PDFTOTEXT", "pdftotext")

PARTS = [
    ("Part I", "Absolute Foundations", "Chapters 1–5", range(1, 6)),
    ("Part II", "Organizing Data & Using the Standard Library", "Chapters 6–10", range(6, 11)),
    ("Part III", "Under the Hood", "Chapters 11–13", range(11, 14)),
    ("Part IV", "Concurrency, Networking & Real-World Apps", "Chapters 14–15", range(14, 16)),
    ("Part V", "Multi-Target Superpowers", "Chapters 16–18", range(16, 19)),
]
CHAPTERS = [
    (f"{number:02d}", BOOK / f"{number:02d}-{slug}.md")
    for number, slug in [
        (1, "welcome-and-setup"),
        (2, "variables-and-basic-types"),
        (3, "making-decisions"),
        (4, "repeating-work"),
        (5, "functions"),
        (6, "lists-slices-and-arrays"),
        (7, "strings-and-dictionaries"),
        (8, "structs-enums-and-match"),
        (9, "handling-errors"),
        (10, "modules-and-stdlib"),
        (11, "vm-vs-native-aot"),
        (12, "strict-mode-and-fixed-types"),
        (13, "memory-and-arc"),
        (14, "async-and-channels"),
        (15, "networking-and-data"),
        (16, "c-ffi-and-unsafe"),
        (17, "webassembly-in-the-browser"),
        (18, "bare-metal-rp2040"),
    ]
]
APPENDICES = [
    ("appendix-a", BOOK / "appendix-a-capstone-project.md"),
    ("appendix-b", BOOK / "appendix-b-errors-and-cheatsheet.md"),
]
FILES = [path for _, path in CHAPTERS] + [path for _, path in APPENDICES]
FILE_IDS = {path.name: f"chapter-{key}" for key, path in CHAPTERS}
FILE_IDS.update({path.name: key for key, path in APPENDICES})


class BlazeLexer(RegexLexer):
    name = "Blaze"
    aliases = ["blaze"]
    filenames = ["*.bl"]
    tokens = {
        "root": [
            (r"\s+", Text.Whitespace),
            (r"#.*$", Comment.Single),
            (r'(?s:""".*?"""|\'\'\'.*?\'\'\')', String),
            (r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'', String),
            (r"\b(?:0x[0-9a-fA-F]+|0b[01]+|0o[0-7]+|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)\b", Number),
            (
                r"\b(?:async|await|and|as|assert|break|case|catch|class|continue|def|elif|else|enum|extends|false|finally|for|from|global|if|import|in|is|match|nil|not|or|pass|return|struct|throw|true|try|while|with|yield)\b",
                Keyword,
            ),
            (r"\b(?:print|len|range|int|float|str|bool|list|dict|set|tuple|bytes|type|isinstance|super)\b", Name.Builtin),
            (r"@[A-Za-z_]\w*", Name.Decorator),
            (r"[A-Za-z_]\w*", Name),
            (r"->|==|!=|<=|>=|\+=|-=|\*=|/=|//=|\*\*=|&&|\|\||\?\?|\?\.|[+\-*/%=<>|&^]", Operator),
            (r"[{}()\[\],.:;]", Punctuation),
        ]
    }


def title_for(path: Path) -> str:
    source = path.read_text(encoding="utf-8")
    match = re.search(r"^#\s+(.+?)\s*$", source, re.MULTILINE)
    if not match:
        raise ValueError(f"No top-level title found in {path}")
    return match.group(1).strip()


def render_fences(source: str) -> str:
    source = source.replace(r"\$", "$")
    fence = re.compile(r"(?m)^```([^\n]*)\n(.*?)^```[ \t]*$", re.DOTALL)
    formatter = HtmlFormatter(nowrap=True)

    def replace(match: re.Match[str]) -> str:
        info = match.group(1).strip().split()
        language = info[0].lower() if info else ""
        code = match.group(2)
        if language == "blaze":
            body = highlight(code, BlazeLexer(), formatter)
            return f'<pre class="code blaze-code"><code>{body}</code></pre>'
        cls = " ".join(["code", "plain", f"lang-{html.escape(language or 'text')}"])
        return f'<pre class="{cls}"><code>{html.escape(code)}</code></pre>'

    return fence.sub(replace, source)


def normalize_markdown_links(source: str) -> str:
    image_root = Path(quote(str(BOOK), safe="/"))
    source = re.sub(
        r"(\]\()assets/([^)]+)(\))",
        lambda match: f"]({image_root}/assets/{quote(match.group(2), safe='/.-_')})",
        source,
    )

    def chapter_link(match: re.Match[str]) -> str:
        target = match.group(2).split("#", 1)[0]
        anchor = FILE_IDS.get(Path(target).name)
        if anchor:
            return f"](#{anchor})"
        return match.group(0)

    return re.sub(r"(\]\()([^)\s]+\.md(?:#[^)]*)?)(\))", lambda m: chapter_link(m), source)


def markdown_html(source: str) -> str:
    source = normalize_markdown_links(render_fences(source))
    result = markdown.markdown(source, extensions=["tables", "sane_lists", "toc"])
    result = re.sub(
        r"<p>Expected output:</p>\s*(<pre\b.*?</pre>)",
        r'<div class="expected"><strong>Expected output</strong>\1</div>',
        result,
        flags=re.DOTALL,
    )
    return wrap_callout_sections(result)


def wrap_callout_sections(fragment: str) -> str:
    heading = re.compile(r"(<h2\b[^>]*>.*?</h2>)(.*?)(?=<h2\b|$)", re.DOTALL)

    def replace(match: re.Match[str]) -> str:
        title = re.sub(r"<[^>]+>", "", match.group(1)).strip().lower()
        classes = []
        if "mini-program" in title:
            classes.append("mini-program")
        if "try it yourself" in title or "exercise" in title:
            classes.append("exercise")
        if "common mistakes" in title:
            classes.append("mistakes")
        if not classes:
            return match.group(0)
        return f'<section class="chapter-callout {" ".join(classes)}">{match.group(1)}{match.group(2)}</section>'

    return heading.sub(replace, fragment)


def chapter_parts() -> dict[int, tuple[str, str, str]]:
    return {
        number: (part, title, caption)
        for part, title, caption, numbers in PARTS
        for number in numbers
    }


def page_breaker(title: str, part: str, details: str) -> str:
    return (
        '<section class="part-divider">'
        '<div class="part-art"><span class="part-kicker">BLAZE PROGRAMMING LANGUAGE</span>'
        f'<p class="part-number">{html.escape(part.upper())}</p>'
        f'<h1>{html.escape(title)}</h1>'
        f'<p class="part-detail">{html.escape(details)}</p>'
        '<span class="part-rule"></span></div></section>'
    )


def toc_html(page_numbers: dict[str, int]) -> str:
    rows = []
    for part, title, caption, numbers in PARTS:
        rows.append(f'<h2 class="toc-part">{html.escape(part)} · {html.escape(title)}</h2>')
        for number in numbers:
            key = f"chapter-{number:02d}"
            chapter_title = title_for(dict(CHAPTERS)[f"{number:02d}"])
            page = page_numbers.get(key, "—")
            rows.append(
                f'<a class="toc-row" href="#{key}"><span>{html.escape(chapter_title)}</span>'
                f'<span class="toc-number">{page}</span></a>'
            )
    rows.append('<h2 class="toc-part">Appendices</h2>')
    for key, path in APPENDICES:
        page = page_numbers.get(key, "—")
        title = title_for(path)
        rows.append(
            f'<a class="toc-row" href="#{key}"><span>{html.escape(title)}</span>'
            f'<span class="toc-number">{page}</span></a>'
        )
    return '<section class="toc-page"><h1>Contents</h1><div class="toc">' + "".join(rows) + "</div></section>"


def front_matter() -> str:
    readme = (BOOK / "README.md").read_text(encoding="utf-8")
    sections = re.split(r"(?m)^## ", readme)
    include = []
    for section in sections:
        if section.startswith("How to use this book") or section.startswith("What this book promises"):
            heading, _, body = section.partition("\n")
            include.append(f"## {heading}\n{body}")
    return (
        '<section class="front-matter"><h1>A note before you begin</h1>'
        + "".join(markdown_html(section) for section in include)
        + "</section>"
    )


def cover_html() -> str:
    return (
        '<section class="cover">'
        '<div class="cover-grid"></div><div class="cover-orb orb-one"></div>'
        '<div class="cover-orb orb-two"></div><div class="cover-content">'
        '<div class="cover-kicker">THE COMPLETE BEGINNER-TO-ADVANCED GUIDE</div>'
        '<div class="version-badge">BLAZE · v1.5.0</div>'
        '<h1>Programming<br><span>in Blaze</span></h1>'
        '<p class="cover-subtitle">A complete guide from zero experience to Native AOT, '
        'WebAssembly, and bare-metal RP2040</p>'
        '<div class="roadmap">'
        '<span>01 · FOUNDATIONS</span><span>02 · DATA</span><span>03 · MEMORY</span>'
        '<span>04 · CONCURRENCY</span><span>05 · TARGETS</span></div>'
        '<div class="cover-footer">LEARN THE LANGUAGE. UNDERSTAND THE MACHINE. BUILD SOMETHING REAL.</div>'
        '</div></section>'
    )


def chapter_html(path: Path, key: str, part: str, part_title: str) -> str:
    raw = path.read_text(encoding="utf-8")
    content = markdown_html(raw)
    title = title_for(path)
    return (
        f'<article class="chapter" id="{key}" data-part="{html.escape(part)}">'
        f'<div class="chapter-running"><span>{html.escape(part.upper())}</span>'
        f'<span>{html.escape(title)}</span></div>'
        f'<p class="chapter-part">{html.escape(part)} · {html.escape(part_title)}</p>'
        f"{content}</article>"
    )


def build_html(page_numbers: dict[str, int]) -> str:
    ranges = chapter_parts()
    body = [cover_html(), toc_html(page_numbers), front_matter()]
    active_part = None
    for number, path in CHAPTERS:
        part, title, caption = ranges[int(number)]
        if part != active_part:
            body.append(page_breaker(title, part, caption))
            active_part = part
        body.append(chapter_html(path, f"chapter-{number}", part, title))
    body.append(page_breaker("Project and Reference", "Appendices", "Capstone · debugging handbook"))
    for key, path in APPENDICES:
        body.append(chapter_html(path, key, "Appendices", "Project and Reference"))
    return f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<title>Programming in Blaze v1.5.0</title>
<style>{CSS}</style></head><body>{''.join(body)}</body></html>"""


def extract_page_numbers(pdf: Path, keys_and_titles: list[tuple[str, str]]) -> dict[str, int]:
    result = subprocess.run(
        [PDFTOTEXT, "-layout", str(pdf), "-"],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    pages = result.stdout.split("\f")

    def compact(text: str) -> str:
        return re.sub(r"\s+", " ", text).strip().casefold()

    numbers: dict[str, int] = {}
    for key, title in keys_and_titles:
        needle = compact(title)
        matches = [index + 1 for index, page in enumerate(pages) if needle in compact(page)]
        if matches:
            numbers[key] = matches[-1]
        else:
            print(f"Warning: could not locate heading in PDF text: {title}", file=sys.stderr)
    return numbers


def render_pdf(html_path: Path, pdf_path: Path, profile: Path) -> None:
    subprocess.run(
        [
            CHROME,
            "--headless",
            "--disable-gpu",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--no-pdf-header-footer",
            f"--user-data-dir={profile}",
            f"--print-to-pdf={pdf_path}",
            html_path.as_uri(),
        ],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=OUTPUT)
    parser.add_argument("--keep-build", action="store_true", help="Keep intermediate HTML and draft PDF under /mnt/Projects.")
    args = parser.parse_args()

    missing = [path for path in FILES if not path.is_file()]
    if missing:
        parser.error("Missing book files: " + ", ".join(str(path) for path in missing))
    if shutil.which(CHROME) is None or shutil.which(PDFTOTEXT) is None:
        parser.error("Headless Chrome and pdftotext are required.")

    build_parent = Path("/mnt/Projects")
    if not build_parent.is_dir():
        parser.error("/mnt/Projects is required for temporary print artifacts.")
    work = Path(tempfile.mkdtemp(prefix="blaze-book-build-", dir=build_parent))
    html_path = work / "book.html"
    draft_pdf = work / "draft.pdf"
    profile = work / "chrome-profile"

    try:
        titles = [(f"chapter-{number}", title_for(path)) for number, path in CHAPTERS]
        titles += [(key, title_for(path)) for key, path in APPENDICES]
        page_numbers: dict[str, int] = {}
        stable = False
        for attempt in range(4):
            html_path.write_text(build_html(page_numbers), encoding="utf-8")
            render_pdf(html_path, draft_pdf, profile / str(attempt))
            discovered = extract_page_numbers(draft_pdf, titles)
            if discovered == page_numbers:
                stable = True
                break
            page_numbers = discovered

        if not stable:
            print("Note: TOC page numbers did not fully settle after four renders; using the last pass.", file=sys.stderr)
        html_path.write_text(build_html(page_numbers), encoding="utf-8")
        args.output.parent.mkdir(parents=True, exist_ok=True)
        render_pdf(html_path, args.output.resolve(), profile / "final")
        info = subprocess.run(["pdfinfo", str(args.output.resolve())], check=True, capture_output=True, text=True)
        page_line = next((line.strip() for line in info.stdout.splitlines() if line.startswith("Pages:")), "Pages: unknown")
        text_check = subprocess.run([PDFTOTEXT, str(args.output.resolve()), "-"], check=True, capture_output=True, text=True)
        if len(text_check.stdout.strip()) < 1000:
            raise RuntimeError("The PDF text layer is unexpectedly small.")
        print(f"Built {args.output.resolve()} ({page_line}; {len(page_numbers)}/{len(titles)} TOC page numbers resolved)")
        if args.keep_build:
            print(f"Intermediate HTML and draft PDF: {work}")
        return 0
    finally:
        if not args.keep_build:
            shutil.rmtree(work)


CSS = r"""
@page {
  size: A4;
  margin: 19mm 18mm 19mm;
  @top-left { content: "PROGRAMMING IN BLAZE"; color: #64748b; font: 700 7.5pt system-ui, sans-serif; letter-spacing: .08em; }
  @top-right { content: "v1.5.0 · COMPLETE GUIDE"; color: #64748b; font: 7.5pt system-ui, sans-serif; }
  @bottom-left { content: "From first program to bare-metal firmware"; color: #64748b; font: 7.5pt system-ui, sans-serif; }
  @bottom-right { content: "Page " counter(page); color: #334155; font: 700 8pt system-ui, sans-serif; }
}
@page:first {
  margin: 0;
  @top-left { content: none; }
  @top-right { content: none; }
  @bottom-left { content: none; }
  @bottom-right { content: none; }
}
* { box-sizing: border-box; }
html { color: #1e293b; font-family: system-ui, -apple-system, "Segoe UI", Arial, sans-serif; font-size: 10pt; }
body { margin: 0; line-height: 1.52; }
a { color: #0369a1; text-decoration: none; }
h1, h2, h3, h4 { color: #0f172a; line-height: 1.18; break-after: avoid; }
h1 { font-size: 26pt; margin: 0 0 15pt; }
h2 { font-size: 17pt; margin: 23pt 0 9pt; }
h3 { font-size: 12.5pt; margin: 18pt 0 7pt; }
p { margin: 0 0 9pt; orphans: 3; widows: 3; }
ul, ol { margin: 4pt 0 12pt; padding-left: 22pt; }
li { margin: 0 0 4pt; }
blockquote { border-left: 3px solid #06b6d4; margin: 12pt 0; padding: 8pt 12pt; background: #ecfeff; color: #164e63; }
table { width: 100%; border-collapse: collapse; margin: 12pt 0 16pt; font-size: 9pt; break-inside: avoid; }
th { background: #0f172a; color: #fff; text-align: left; }
th, td { padding: 6pt 7pt; border: 1px solid #cbd5e1; vertical-align: top; }
tr:nth-child(even) td { background: #f8fafc; }
img { display: block; max-width: 100%; max-height: 82mm; height: auto; margin: 12pt auto 18pt; object-fit: contain; break-inside: avoid; }
code { font-family: "DejaVu Sans Mono", "Liberation Mono", monospace; font-size: .88em; color: #0f4c81; background: #f1f5f9; padding: .08em .25em; border-radius: 3px; }
pre.code { margin: 9pt 0 13pt; padding: 10pt 11pt; border-radius: 7pt; background: #0f172a; color: #e2e8f0; font: 8.2pt/1.42 "DejaVu Sans Mono", "Liberation Mono", monospace; white-space: pre-wrap; overflow-wrap: anywhere; tab-size: 4; break-inside: avoid; }
pre.code code { background: transparent; color: inherit; padding: 0; font: inherit; }
pre.blaze-code .k { color: #c4b5fd; } pre.blaze-code .nb { color: #67e8f9; }
pre.blaze-code .s, pre.blaze-code .s1, pre.blaze-code .s2 { color: #86efac; }
pre.blaze-code .c, pre.blaze-code .c1 { color: #94a3b8; font-style: italic; }
pre.blaze-code .m, pre.blaze-code .mi, pre.blaze-code .mf { color: #fbbf24; }
pre.blaze-code .o { color: #f0abfc; } pre.blaze-code .nd { color: #67e8f9; }
pre.lang-text, pre.lang-console { background: #f1f5f9; color: #0f172a; border: 1px solid #cbd5e1; }
.expected { margin: 8pt 0 15pt; padding: 8pt 10pt; background: #ecfdf5; border-left: 4px solid #10b981; border-radius: 4pt; break-inside: avoid; }
.expected strong { display: block; margin: 0 0 3pt; color: #047857; font-size: 8pt; text-transform: uppercase; letter-spacing: .06em; }
.expected pre { margin: 0; padding: 6pt 8pt; background: #f0fdf4; color: #14532d; font: 8pt/1.4 "DejaVu Sans Mono", monospace; white-space: pre-wrap; overflow-wrap: anywhere; }
.chapter { page-break-before: always; break-before: page; }
.chapter h1 { font-size: 27pt; margin: 2pt 0 15pt; padding-bottom: 10pt; border-bottom: 2px solid #06b6d4; }
.chapter-part { color: #0369a1; font-size: 8pt; font-weight: 700; text-transform: uppercase; letter-spacing: .08em; margin: 0 0 8pt; }
.chapter-running { display: flex; justify-content: space-between; color: #64748b; font-size: 7pt; text-transform: uppercase; letter-spacing: .06em; margin: 0 0 8pt; border-bottom: 1px solid #cbd5e1; padding-bottom: 5pt; }
.chapter-callout { margin: 12pt 0 16pt; padding: 2pt 12pt 4pt; border-left: 4px solid #06b6d4; background: #f0f9ff; border-radius: 0 7pt 7pt 0; }
.chapter-callout h2 { margin-top: 12pt; }
.chapter-callout.mini-program { border-left-color: #0891b2; background: #ecfeff; }
.chapter-callout.exercise { border-left-color: #d97706; background: #fffbeb; }
.chapter-callout.mistakes { border-left-color: #dc2626; background: #fff7ed; }
.part-divider { page-break-before: always; break-before: page; page-break-after: always; break-after: page; min-height: 225mm; display: flex; align-items: center; padding: 20mm; margin: -19mm -18mm; background: #0f172a; color: white; position: relative; overflow: hidden; }
.part-art { position: relative; z-index: 1; width: 100%; border-left: 5px solid #fbbf24; padding: 0 0 0 24pt; }
.part-divider h1 { color: white; font-size: 34pt; max-width: 150mm; }
.part-kicker { color: #67e8f9; font-size: 8pt; font-weight: 700; letter-spacing: .15em; }
.part-number { color: #fbbf24; font-weight: 800; letter-spacing: .12em; margin-top: 32pt; }
.part-detail { color: #cbd5e1; font-size: 13pt; }
.part-rule { display: block; width: 45mm; height: 3px; background: #22d3ee; margin-top: 22pt; }
.cover { height: 297mm; page-break-after: always; break-after: page; background: #0b1220; color: #f8fafc; position: relative; overflow: hidden; padding: 30mm 25mm; }
.cover-content { position: relative; z-index: 2; }
.cover-grid { position: absolute; inset: 0; opacity: .14; background-image: linear-gradient(#64748b 1px, transparent 1px), linear-gradient(90deg, #64748b 1px, transparent 1px); background-size: 22mm 22mm; transform: perspective(800px) rotateY(-12deg) scale(1.25); }
.cover-orb { position: absolute; border-radius: 50%; filter: blur(1px); opacity: .8; }
.orb-one { width: 115mm; height: 115mm; right: -25mm; top: 28mm; background: radial-gradient(circle at 35% 35%, #22d3ee, #164e63 45%, transparent 72%); }
.orb-two { width: 100mm; height: 100mm; right: 20mm; bottom: -34mm; background: radial-gradient(circle at 40% 40%, #fbbf24, #78350f 46%, transparent 72%); opacity: .55; }
.cover-kicker { color: #67e8f9; font-size: 8pt; font-weight: 700; letter-spacing: .18em; }
.version-badge { display: inline-block; margin-top: 18mm; padding: 5pt 10pt; border: 1px solid #fbbf24; color: #fcd34d; border-radius: 20pt; font-size: 8pt; font-weight: 700; }
.cover h1 { color: white; font-size: 52pt; line-height: .98; margin: 13mm 0 8mm; letter-spacing: -.04em; }
.cover h1 span { color: #22d3ee; }
.cover-subtitle { max-width: 135mm; color: #cbd5e1; font-size: 16pt; line-height: 1.4; }
.roadmap { display: flex; flex-wrap: wrap; gap: 7pt; max-width: 150mm; margin-top: 22mm; }
.roadmap span { border: 1px solid #475569; background: #172033; color: #e2e8f0; border-radius: 5pt; padding: 6pt 8pt; font-size: 7.5pt; font-weight: 700; }
.cover-footer { position: absolute; bottom: 10mm; left: 0; color: #94a3b8; font-size: 7pt; letter-spacing: .08em; }
.toc-page { page-break-before: always; break-before: page; page-break-after: always; break-after: page; }
.toc-page h1 { font-size: 30pt; border-bottom: 2px solid #06b6d4; padding-bottom: 10pt; }
.toc-part { color: #0369a1; font-size: 12pt; margin: 14pt 0 3pt; }
.toc-row { display: flex; justify-content: space-between; gap: 10pt; border-bottom: 1px dotted #94a3b8; padding: 3pt 2pt; color: #1e293b; font-size: 9pt; }
.toc-row span:first-child { flex: 1; }
.toc-number { color: #475569; min-width: 18pt; text-align: right; }
.front-matter { page-break-before: always; break-before: page; }
.front-matter > h1 { color: #0369a1; }
.front-matter h2 { font-size: 18pt; }
"""


if __name__ == "__main__":
    raise SystemExit(main())
