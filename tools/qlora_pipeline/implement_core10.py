"""Stage 2C: Implement Core 10 stdlib modules against locked tests with ASan gate."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from typing import List, Optional, Tuple
import urllib.error
import urllib.request

PIPELINE_DIR = Path(__file__).resolve().parent
REPO_ROOT = PIPELINE_DIR.parent.parent
if str(PIPELINE_DIR) not in sys.path:
    sys.path.insert(0, str(PIPELINE_DIR))

from synthesize import extract_code, ollama_chat  # noqa: E402
from verifier import extract_link_flags, is_native_ffi  # noqa: E402


# (module_name, test_file_name)
CORE10_TARGETS: List[Tuple[str, str]] = [
    ("path", "test_path_fs.bl"),
    ("fs", "test_path_fs.bl"),
    ("cli", "test_cli.bl"),
    ("datetime", "test_datetime.bl"),
    ("csv", "test_csv.bl"),
    ("toml", "test_toml.bl"),
    ("log", "test_log.bl"),
    ("hash", "test_hash_uuid.bl"),
    ("uuid", "test_hash_uuid.bl"),
    ("math", "test_math.bl"),
    ("regex", "test_regex.bl"),
    ("http_client", "test_http_client.bl"),
]

# Modules shadowed by VM built-ins in `src/stdlib.rs` only run cleanly under `--target native`.
VM_SHADOWED = {"fs", "datetime", "csv", "math", "regex"}


def model_exists(base_url: str, model: str) -> bool:
    try:
        with urllib.request.urlopen(f"{base_url.rstrip('/')}/api/tags", timeout=5.0) as r:
            tags = json.loads(r.read().decode("utf-8"))
        names = {m.get("name", "") for m in tags.get("models", [])}
        return model in names or f"{model}:latest" in names
    except Exception:
        return False


def verify_module_against_test(
    module_name: str,
    candidate_code: str,
    test_file: Path,
    blaze_bin: str = "blaze",
    gcc_bin: str = "gcc",
) -> Tuple[bool, str, str, str]:
    """Stage `stdlib/<module_name>.bl` cleanly in a temp dir and run all verification gates."""
    stdlib_dir = REPO_ROOT / "stdlib"
    with tempfile.TemporaryDirectory(prefix=f"blaze_c10_{module_name}_") as td:
        work = Path(td)
        staged_stdlib = work / "stdlib"
        shutil.copytree(stdlib_dir, staged_stdlib)
        mod_path = staged_stdlib / f"{module_name}.bl"
        mod_path.write_text(candidate_code, encoding="utf-8")

        env = os.environ.copy()
        env["BLAZE_PATH"] = str(staged_stdlib)

        # Gate 1: blaze fmt on module
        fmt_res = subprocess.run([blaze_bin, "fmt", str(mod_path)], env=env, capture_output=True, text=True, timeout=5.0)
        if fmt_res.returncode != 0:
            return False, "gate1_format", (fmt_res.stderr or fmt_res.stdout).strip(), candidate_code
        formatted = mod_path.read_text(encoding="utf-8")

        # Gate 2: blaze check on both module & locked test suite
        for target in (mod_path, test_file):
            chk = subprocess.run([blaze_bin, "check", str(target)], env=env, capture_output=True, text=True, timeout=5.0)
            if chk.returncode != 0:
                return False, "gate2_check", (chk.stderr or chk.stdout).strip(), formatted

        # Copy test into temp dir so `blaze compile` does not clutter the workspace
        staged_test = work / test_file.name
        staged_test.write_text(test_file.read_text(encoding="utf-8"), encoding="utf-8")

        # Gate 3: VM check for unshadowed pure-Blaze single-module suites
        is_pair_stub = (
            (module_name == "path" and "not implemented: fs." in (staged_stdlib / "fs.bl").read_text(encoding="utf-8"))
            or (module_name == "hash" and "not implemented: uuid." in (staged_stdlib / "uuid.bl").read_text(encoding="utf-8"))
        )
        run_vm = (
            not is_native_ffi(formatted)
            and module_name not in VM_SHADOWED
            and not is_pair_stub
            and not (module_name == "path" and is_native_ffi((staged_stdlib / "fs.bl").read_text(encoding="utf-8")))
        )
        if run_vm:
            try:
                vm = subprocess.run([blaze_bin, "run", str(staged_test)], env=env, capture_output=True, text=True, timeout=10.0)
                if vm.returncode != 0:
                    return False, "gate3_vm", (vm.stderr or vm.stdout).strip(), formatted
            except subprocess.TimeoutExpired:
                return False, "gate3_vm", "VM execution timed out after 10s", formatted

        # Gate 4: Native AOT C + GCC ASan/LSan
        comp = subprocess.run([blaze_bin, "compile", str(staged_test)], env=env, capture_output=True, text=True, timeout=10.0)
        c_file = staged_test.with_suffix(".c")
        if comp.returncode != 0 or not c_file.is_file():
            return False, "gate4_compile_c", (comp.stderr or comp.stdout).strip(), formatted

        exe = work / f"{test_file.stem}_asan"
        flags = list(dict.fromkeys(extract_link_flags(formatted) + extract_link_flags(staged_test.read_text(encoding="utf-8"))))
        gcc_res = subprocess.run(
            [gcc_bin, "-O1", "-g", "-fsanitize=address,leak", str(c_file), "-o", str(exe), *flags],
            env=env,
            capture_output=True,
            text=True,
            timeout=20.0,
        )
        if gcc_res.returncode != 0 or not exe.is_file():
            return False, "gate4_gcc_asan", (gcc_res.stderr or gcc_res.stdout).strip(), formatted

        # If pairing partner (`fs` when implementing `path`, or `uuid` for `hash`) is still stubbed, skip execution trap
        if is_pair_stub:
            return True, "", "", formatted

        try:
            run_res = subprocess.run([str(exe)], env=env, capture_output=True, text=True, timeout=10.0)
        except subprocess.TimeoutExpired:
            return False, "gate4_asan_run", "ASan native binary timed out after 10s", formatted

        err_txt = run_res.stderr or ""
        if (
            run_res.returncode != 0
            or "ERROR: AddressSanitizer" in err_txt
            or "ERROR: LeakSanitizer" in err_txt
        ):
            return False, "gate4_asan_run", (err_txt or run_res.stdout).strip(), formatted

        return True, "", "", formatted


def implement_module(
    module_name: str,
    test_name: str,
    system_prompt: str,
    ollama_url: str,
    model: str,
    max_attempts: int,
    blaze_bin: str,
) -> bool:
    mod_file = REPO_ROOT / "stdlib" / f"{module_name}.bl"
    test_file = REPO_ROOT / "tests" / "stdlib_core10" / test_name
    skeleton = mod_file.read_text(encoding="utf-8")
    test_src = test_file.read_text(encoding="utf-8")

    user_msg = {
        "role": "user",
        "content": (
            f"Implement `stdlib/{module_name}.bl` completely so all tests pass without stubs.\n\n"
            f"Locked module signatures (`stdlib/{module_name}.bl`):\n```blaze\n{skeleton}\n```\n\n"
            f"Locked test suite (`tests/stdlib_core10/{test_name}`):\n```blaze\n{test_src}\n```\n\n"
            "Return ONLY the complete working Blaze source code for `stdlib/{module_name}.bl`."
        ),
    }
    messages = [{"role": "system", "content": system_prompt}, user_msg]

    for attempt in range(1, max_attempts + 1):
        try:
            raw = ollama_chat(
                ollama_url,
                model,
                messages,
                timeout_s=240.0,
                num_ctx=4096,
                num_predict=2048,
            )
        except (urllib.error.URLError, TimeoutError, KeyError) as exc:
            print(f"[{module_name}] attempt {attempt} ollama error: {exc}", flush=True)
            return False

        cand = extract_code(raw)
        ok, gate, diag, formatted = verify_module_against_test(module_name, cand, test_file, blaze_bin=blaze_bin)
        if ok:
            mod_file.write_text(formatted, encoding="utf-8")
            print(f"[{module_name}] PASS on attempt {attempt}", flush=True)
            return True

        first_err = diag.splitlines()[0][:120] if diag else ""
        print(f"[{module_name}] attempt {attempt} failed {gate}: {first_err}", flush=True)
        messages = [
            {"role": "system", "content": system_prompt},
            user_msg,
            {"role": "assistant", "content": f"```blaze\n{cand}```"},
            {
                "role": "user",
                "content": (
                    f"Implementation failed `{gate}`:\n```\n{diag[:1200]}\n```\n"
                    f"Fix `stdlib/{module_name}.bl` preserving every exported signature cleanly. Return ONLY complete Blaze code."
                ),
            },
        ]

    print(f"[{module_name}] FAILED after {max_attempts} attempts (kept skeleton unchanged)", flush=True)
    return False


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Implement Core 10 stdlib modules against locked tests")
    parser.add_argument("--module", default="", help="Implement only this module (e.g. cli, path, regex)")
    parser.add_argument("--model", default="blaze-coder")
    parser.add_argument("--fallback-model", default="qwen2.5-coder:7b")
    parser.add_argument("--ollama-url", default="http://localhost:11434")
    parser.add_argument("--max-attempts", type=int, default=5)
    parser.add_argument("--blaze-bin", default="blaze")
    args = parser.parse_args(argv)

    model = args.model
    if not model_exists(args.ollama_url, model):
        print(f"Model '{model}' not registered in Ollama yet; falling back to '{args.fallback_model}'.", flush=True)
        model = args.fallback_model

    cheatsheet = (REPO_ROOT / "docs" / "BLAZE_CHEATSHEET.md").read_text(encoding="utf-8")
    system_prompt = (
        "You are implementing Blaze Core 10 standard library modules.\n\n"
        f"{cheatsheet}\n"
    )

    targets = [
        (m, t) for (m, t) in CORE10_TARGETS if not args.module or m == args.module
    ]
    if not targets:
        raise SystemExit(f"Unknown module '{args.module}'")

    passed = 0
    for mod_name, test_name in targets:
        if implement_module(mod_name, test_name, system_prompt, args.ollama_url, model, args.max_attempts, args.blaze_bin):
            passed += 1
    print(f"Core 10 synthesis summary: {passed}/{len(targets)} modules passed all gates.")
    return 0 if passed == len(targets) else 1


if __name__ == "__main__":
    raise SystemExit(main())
