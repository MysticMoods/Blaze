#!/usr/bin/env python3
"""Verify every runnable Blaze fence in docs/book with the local compiler."""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path


TARGETS = {"vm", "check", "native", "wasm32", "rp2040"}
OPEN_FENCE = re.compile(r"^\s*```blaze\s*$")
CLOSE_FENCE = re.compile(r"^\s*```\s*$")
TEST_MARKER = re.compile(r"<!--\s*test:\s*([a-zA-Z0-9_-]+)\s*-->")
PROJECT_MARKER = re.compile(r"<!--\s*project:\s*([a-zA-Z0-9_-]+)\s*-->")
FILE_MARKER = re.compile(r"<!--\s*file:\s*([^<>]+?)\s*-->")
ENTRY_MARKER = re.compile(r"<!--\s*entry:\s*([^<>]+?)\s*-->")


@dataclass(frozen=True)
class Example:
    path: Path
    line: int
    number: int
    target: str
    source: str
    project: str | None = None
    filename: str = "example.bl"
    entry: str | None = None

    @property
    def label(self) -> str:
        return f"{self.path}:{self.line} (example {self.number}, {self.target})"


def extract_examples(book_dir: Path) -> tuple[list[Example], list[str]]:
    examples: list[Example] = []
    errors: list[str] = []
    for path in sorted(book_dir.rglob("*.md")):
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except OSError as exc:
            errors.append(f"{path}: cannot read Markdown: {exc}")
            continue

        pending_target: str | None = None
        pending_project: str | None = None
        pending_file: str | None = None
        pending_entry: str | None = None
        index = 0
        number = 0
        while index < len(lines):
            marker = TEST_MARKER.search(lines[index])
            if marker:
                pending_target = marker.group(1).lower()
                if pending_target not in TARGETS:
                    errors.append(
                        f"{path}:{index + 1}: unknown test target "
                        f"{pending_target!r}; expected one of {', '.join(sorted(TARGETS))}"
                    )
                index += 1
                continue

            project_marker = PROJECT_MARKER.search(lines[index])
            if project_marker:
                pending_project = project_marker.group(1)
                index += 1
                continue

            file_marker = FILE_MARKER.search(lines[index])
            if file_marker:
                pending_file = file_marker.group(1).strip()
                index += 1
                continue

            entry_marker = ENTRY_MARKER.search(lines[index])
            if entry_marker:
                pending_entry = entry_marker.group(1).strip()
                index += 1
                continue

            if OPEN_FENCE.match(lines[index]):
                start = index + 1
                target = pending_target or "vm"
                project = pending_project
                filename = pending_file or "example.bl"
                entry = pending_entry
                pending_target = None
                pending_project = None
                pending_file = None
                pending_entry = None
                index += 1
                body: list[str] = []
                while index < len(lines) and not CLOSE_FENCE.match(lines[index]):
                    body.append(lines[index])
                    index += 1
                if index == len(lines):
                    errors.append(f"{path}:{start}: unclosed ```blaze fence")
                    break
                number += 1
                if target in TARGETS:
                    if project is not None and Path(filename).is_absolute():
                        errors.append(f"{path}:{start}: project file path must be relative")
                        index += 1
                        continue
                    if project is not None and ".." in Path(filename).parts:
                        errors.append(f"{path}:{start}: project file path cannot escape its directory")
                        index += 1
                        continue
                    if project is not None and Path(filename).suffix != ".bl":
                        errors.append(f"{path}:{start}: project source filename must end in .bl")
                        index += 1
                        continue
                    if entry and (
                        Path(entry).is_absolute()
                        or ".." in Path(entry).parts
                        or Path(entry).suffix != ".bl"
                    ):
                        errors.append(f"{path}:{start}: project entry must be a relative .bl path")
                        index += 1
                        continue
                    examples.append(
                        Example(
                            path,
                            start,
                            number,
                            target,
                            "\n".join(body) + "\n",
                            project,
                            filename,
                            entry,
                        )
                    )
                index += 1
                continue

            if lines[index].strip() and not lines[index].lstrip().startswith("<!--"):
                pending_target = None
                pending_project = None
                pending_file = None
                pending_entry = None
            elif lines[index].lstrip().startswith("```"):
                pending_target = None
                pending_project = None
                pending_file = None
                pending_entry = None
            index += 1
    return examples, errors


def run_command(
    command: list[str], cwd: Path, env: dict[str, str], timeout: int
) -> tuple[bool, str]:
    try:
        result = subprocess.run(
            command,
            cwd=cwd,
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        output = exc.stdout or ""
        if isinstance(output, bytes):
            output = output.decode(errors="replace")
        return False, f"timed out after {timeout}s\n{output}"
    except OSError as exc:
        return False, f"could not start {command[0]!r}: {exc}"
    return result.returncode == 0, result.stdout


def verify(
    examples: list[Example],
    compiler: str,
    crate_root: Path,
    timeout: int,
) -> tuple[bool, str]:
    with tempfile.TemporaryDirectory(prefix="blaze-book-") as directory:
        work = Path(directory)
        for example in examples:
            source = work / example.filename if example.project else work / "example.bl"
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_text(example.source, encoding="utf-8")
        env = os.environ.copy()
        env["BLAZE_PATH"] = str(crate_root / "stdlib")
        example = examples[0]
        source_name = example.filename if example.project else "example.bl"
        entry_name = next((item.entry for item in examples if item.entry), None)
        if example.project:
            entry_name = entry_name or ("main.bl" if (work / "main.bl").is_file() else None)
            if entry_name is None:
                return False, "project example needs <!-- entry: path/to/main.bl -->"
            if not (work / entry_name).is_file():
                return False, f"project entry file does not exist: {entry_name}"
            source_name = entry_name
        source = work / source_name

        if example.target == "vm":
            command = [compiler, "run", source_name]
        elif example.target == "check":
            command = [compiler, "check", source_name]
        elif example.target == "native":
            binary = work / "example-native"
            command = [
                compiler,
                "build",
                "--target",
                "native",
                "-o",
                str(binary),
                source_name,
            ]
        else:
            suffix = ".wasm" if example.target == "wasm32" else ".uf2"
            output = work / f"example{suffix}"
            command = [
                compiler,
                "build",
                "--target",
                example.target,
                "-o",
                str(output),
                source_name,
            ]

        ok, output = run_command(command, work, env, timeout)
        if not ok:
            return False, f"$ {' '.join(command)}\n{output}"

        if example.target == "native":
            ok, output = run_command([str(binary)], work, env, timeout)
            if not ok:
                return False, f"$ {binary}\n{output}"
        return True, output


def _default_blaze(crate_root: Path) -> str:
    for candidate in (
        crate_root / "target" / "release" / "blaze",
        crate_root / "target" / "debug" / "blaze",
    ):
        if candidate.is_file():
            return str(candidate)
    return shutil.which("blaze") or "blaze"


def main() -> int:
    script = Path(__file__).resolve()
    crate_root = script.parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--book-dir",
        type=Path,
        default=crate_root / "docs" / "book",
        help="directory whose Markdown files contain the examples",
    )
    parser.add_argument(
        "--blaze",
        default=_default_blaze(crate_root),
        help="path to the Blaze compiler binary",
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=45,
        help="maximum seconds for each compile or execution step",
    )
    args = parser.parse_args()

    book_dir = args.book_dir.resolve()
    if not book_dir.is_dir():
        print(f"book directory does not exist: {book_dir}", file=sys.stderr)
        return 2
    compiler = str(Path(args.blaze).expanduser().resolve())
    examples, errors = extract_examples(book_dir)
    if errors:
        for error in errors:
            print(f"ERROR {error}", file=sys.stderr)
    if not examples:
        print(f"no ```blaze examples found in {book_dir}", file=sys.stderr)
        return 2

    passed = 0
    failed = 0
    tasks: list[list[Example]] = []
    projects: dict[tuple[str, str], list[Example]] = {}
    for example in examples:
        if example.project:
            projects.setdefault((example.project, example.target), []).append(example)
        else:
            tasks.append([example])
    tasks.extend(projects.values())

    for task in tasks:
        example = task[0]
        duplicate_files = {
            item.filename for item in task if sum(other.filename == item.filename for other in task) > 1
        }
        if duplicate_files:
            ok = False
            output = f"project declares duplicate file(s): {', '.join(sorted(duplicate_files))}"
        else:
            ok, output = verify(task, compiler, crate_root, args.timeout)
        if ok:
            passed += len(task)
            for item in task:
                print(f"PASS {item.label}")
        else:
            failed += len(task)
            for item in task:
                print(f"FAIL {item.label}", file=sys.stderr)
            if output.strip():
                print(output.rstrip(), file=sys.stderr)

    print(f"\n{passed}/{len(examples)} examples passed; {failed} failed")
    return 1 if errors or failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
