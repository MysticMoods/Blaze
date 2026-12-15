"""4-stage compiler + VM/Native parity + ASan/LSan rejection gate."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import re
import subprocess
import tempfile
from typing import List


@dataclass
class VerifyResult:
    ok: bool
    failed_gate: str
    diagnostic: str
    formatted_code: str
    vm_stdout: str = ""


_LINK_RE = re.compile(r"""link\(\s*["']([A-Za-z0-9_+-]+)["']\s*\)""")
_NATIVE_FFI_RE = re.compile(r"""^\s*(?:extern\s+def\b|c_import\s*\(|link\s*\()""", re.M)


def is_native_ffi(code: str) -> bool:
    return bool(_NATIVE_FFI_RE.search(code))


def extract_link_flags(code: str) -> List[str]:
    flags = ["-lm"]
    seen = {"m"}
    if re.search(r"^\s*(?:import|from)\s+sqlite\b", code, re.M):
        if "sqlite3" not in seen:
            flags.append("-lsqlite3")
            seen.add("sqlite3")
    if re.search(r"^\s*(?:import|from)\s+aio\b", code, re.M):
        flags.append("-lpthread")
    for lib in _LINK_RE.findall(code):
        if lib not in seen:
            flags.append(f"-l{lib}")
            seen.add(lib)
    if 'c_import("zlib.h")' in code and "z" not in seen:
        flags.append("-lz")
        seen.add("z")
    return flags


def verify_candidate(
    code: str,
    blaze_bin: str = "blaze",
    gcc_bin: str = "gcc",
    run_timeout_s: float = 5.0,
) -> VerifyResult:
    """Verify candidate Blaze code through Format -> Check -> VM Run -> Native ASan/LSan."""
    with tempfile.TemporaryDirectory(prefix="blaze_qlora_") as td:
        work = Path(td)
        src = work / "candidate.bl"
        src.write_text(code, encoding="utf-8")

        # Gate 1: Format
        fmt_res = subprocess.run(
            [blaze_bin, "fmt", str(src)],
            cwd=work,
            capture_output=True,
            text=True,
            timeout=run_timeout_s,
        )
        if fmt_res.returncode != 0:
            diag = (fmt_res.stderr or fmt_res.stdout).strip()
            return VerifyResult(False, "gate1_format", diag, code)

        formatted = src.read_text(encoding="utf-8")

        # Gate 2: Typecheck
        chk_res = subprocess.run(
            [blaze_bin, "check", str(src)],
            cwd=work,
            capture_output=True,
            text=True,
            timeout=run_timeout_s,
        )
        if chk_res.returncode != 0:
            diag = (chk_res.stderr or chk_res.stdout).strip()
            return VerifyResult(False, "gate2_check", diag, formatted)

        # Gate 3: VM Execution (skip for Native AOT C-FFI modules using extern def / c_import / link)
        native_only = is_native_ffi(formatted)
        vm_out = ""
        if not native_only:
            try:
                vm_res = subprocess.run(
                    [blaze_bin, "run", str(src)],
                    cwd=work,
                    capture_output=True,
                    text=True,
                    timeout=run_timeout_s,
                )
            except subprocess.TimeoutExpired:
                return VerifyResult(
                    False,
                    "gate3_vm",
                    f"RuntimeError: VM execution timed out after {run_timeout_s:.0f}s (possible infinite loop)",
                    formatted,
                )
            if vm_res.returncode != 0:
                diag = (vm_res.stderr or vm_res.stdout).strip()
                return VerifyResult(False, "gate3_vm", diag, formatted)
            vm_out = vm_res.stdout

        # Gate 4a: Transpile to C via `blaze compile`
        comp_res = subprocess.run(
            [blaze_bin, "compile", str(src)],
            cwd=work,
            capture_output=True,
            text=True,
            timeout=10.0,
        )
        c_file = src.with_suffix(".c")
        if comp_res.returncode != 0 or not c_file.is_file():
            diag = (comp_res.stderr or comp_res.stdout).strip()
            return VerifyResult(False, "gate4_compile_c", diag, formatted, vm_out)

        # Gate 4b: GCC with AddressSanitizer + LeakSanitizer
        exe = work / "candidate_asan"
        gcc_cmd = [
            gcc_bin,
            "-O1",
            "-g",
            "-fsanitize=address,leak",
            str(c_file),
            "-o",
            str(exe),
            *extract_link_flags(formatted),
        ]
        gcc_res = subprocess.run(gcc_cmd, cwd=work, capture_output=True, text=True, timeout=20.0)
        if gcc_res.returncode != 0 or not exe.is_file():
            diag = (gcc_res.stderr or gcc_res.stdout).strip()
            return VerifyResult(False, "gate4_gcc_asan", diag, formatted, vm_out)

        # Gate 4c: Run ASan binary and check 0 leaks + stdout parity with VM
        try:
            bin_res = subprocess.run(
                [str(exe)],
                cwd=work,
                capture_output=True,
                text=True,
                timeout=run_timeout_s,
            )
        except subprocess.TimeoutExpired:
            return VerifyResult(
                False,
                "gate4_asan_run",
                f"RuntimeError: native ASan binary timed out after {run_timeout_s:.0f}s",
                formatted,
                vm_out,
            )

        combined_err = bin_res.stderr or ""
        if (
            bin_res.returncode != 0
            or "ERROR: AddressSanitizer" in combined_err
            or "ERROR: LeakSanitizer" in combined_err
            or "runtime error:" in combined_err
        ):
            diag = (combined_err or bin_res.stdout).strip()
            return VerifyResult(False, "gate4_asan_run", diag, formatted, vm_out)

        if not native_only and bin_res.stdout != vm_out:
            return VerifyResult(
                False,
                "gate4_parity",
                f"Native output differs from VM output.\nVM stdout: {vm_out!r}\nNative stdout: {bin_res.stdout!r}",
                formatted,
                vm_out,
            )

        return VerifyResult(True, "", "", formatted, bin_res.stdout if native_only else vm_out)
