"""Stage 2B: Local Ollama compiler-verified dataset & repair-pair synthesis."""

from __future__ import annotations

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor, as_completed
import hashlib
import json
from pathlib import Path
import re
import sys
import threading
from typing import Any, Dict, List, Optional
import urllib.error
import urllib.request

PIPELINE_DIR = Path(__file__).resolve().parent
REPO_ROOT = PIPELINE_DIR.parent.parent
if str(PIPELINE_DIR) not in sys.path:
    sys.path.insert(0, str(PIPELINE_DIR))

from seeds import TaskSeed, generate_seeds, load_anchors  # noqa: E402
from verifier import VerifyResult, verify_candidate  # noqa: E402


_CODE_BLOCK_RE = re.compile(r"```(?:blaze|python|bl)?\s*\n(.*?)```", re.S)


def extract_code(raw: str) -> str:
    m = _CODE_BLOCK_RE.search(raw)
    if m:
        return m.group(1).strip() + "\n"
    return raw.strip() + "\n"


def normalize_hash(code: str) -> str:
    collapsed = "\n".join(line.strip() for line in code.splitlines() if line.strip())
    return hashlib.sha256(collapsed.encode("utf-8")).hexdigest()


_OLLAMA_LOCK = threading.Lock()


def ollama_chat(
    base_url: str,
    model: str,
    messages: List[Dict[str, str]],
    timeout_s: float = 240.0,
    num_ctx: int = 4096,
    num_predict: int = 480,
) -> str:
    payload = json.dumps(
        {
            "model": model,
            "messages": messages,
            "stream": False,
            "keep_alive": "15m",
            "options": {"temperature": 0.3, "num_ctx": num_ctx, "num_predict": num_predict},
        }
    ).encode("utf-8")
    req = urllib.request.Request(
        f"{base_url.rstrip('/')}/api/chat",
        data=payload,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    # Local Ollama runs with n_parallel=1 on 4 GB VRAM; serialize HTTP calls so
    # queued requests cannot time out waiting on another prompt while keeping KV cache warm.
    with _OLLAMA_LOCK:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            body = json.loads(resp.read().decode("utf-8"))
    return body["message"]["content"]


def categorize_error(gate: str, diagnostic: str) -> str:
    if "AddressSanitizer" in diagnostic or "LeakSanitizer" in diagnostic:
        return f"{gate}:sanitizer"
    if "type check failed" in diagnostic or "E0003" in diagnostic:
        return f"{gate}:type_check"
    if "E0004" in diagnostic or "unsupported by this target" in diagnostic:
        return f"{gate}:unsupported_codegen"
    if "Parse error" in diagnostic or "E0002" in diagnostic:
        return f"{gate}:parse"
    if "timed out" in diagnostic:
        return f"{gate}:timeout"
    if gate == "gate4_parity":
        return "gate4_parity:output_mismatch"
    return gate or "unknown"


def process_seed(
    seed: TaskSeed,
    system_prompt: str,
    base_url: str,
    model: str,
    max_repairs: int,
    blaze_bin: str,
) -> Dict[str, Any]:
    base_user_msg = {
        "role": "user",
        "content": (
            f"{seed.instruction}\n\n"
            "Rules: Output ONLY concise raw Blaze source code (<60 lines, no prose). "
            "Include a `def main() -> nil` entrypoint called at the bottom (`main()`) unless top-level `aio.run(main())` is used. "
            "Do not leave stub throws or infinite loops."
        ),
    }
    messages: List[Dict[str, str]] = [
        {"role": "system", "content": system_prompt},
        base_user_msg,
    ]

    transitions: List[Dict[str, Any]] = []
    last_diag = ""
    last_gate = ""

    for attempt in range(max_repairs + 1):
        try:
            raw = ollama_chat(base_url, model, messages)
        except (urllib.error.URLError, TimeoutError, KeyError) as exc:
            return {
                "seed": seed,
                "ok": False,
                "attempt": attempt + 1,
                "error_cat": "ollama_error",
                "last_gate": "ollama",
                "last_diag": str(exc),
                "transitions": [],
            }

        candidate = extract_code(raw)
        res: VerifyResult = verify_candidate(candidate, blaze_bin=blaze_bin)

        if res.ok:
            return {
                "seed": seed,
                "ok": True,
                "attempts": attempt + 1,
                "clean_code": res.formatted_code,
                "vm_stdout": res.vm_stdout.strip(),
                "transitions": [
                    {**t, "fixed_code": res.formatted_code} for t in transitions
                ],
            }

        last_gate = res.failed_gate
        last_diag = res.diagnostic[:1000]
        print(f"  [{seed.seed_id}] attempt {attempt + 1} failed {last_gate}", flush=True)
        transitions.append(
            {
                "seed_id": seed.seed_id,
                "category": seed.category,
                "instruction": seed.instruction,
                "attempt": attempt + 1,
                "failed_gate": res.failed_gate,
                "broken_code": candidate,
                "diagnostic": last_diag,
            }
        )

        if attempt < max_repairs:
            # Keep only [system, task, latest_broken, latest_diagnostic] so multi-turn repairs stay within 3072 ctx.
            messages = [
                {"role": "system", "content": system_prompt},
                base_user_msg,
                {"role": "assistant", "content": f"```blaze\n{candidate}```"},
                {
                    "role": "user",
                    "content": (
                        f"Your Blaze code failed `{res.failed_gate}` with this exact diagnostic:\n"
                        f"```\n{last_diag}\n```\n"
                        "Fix the code carefully following the Blaze Cheatsheet so it passes `blaze fmt`, "
                        "`blaze check`, `blaze run`, and `blaze compile` + ASan with matching stdout. "
                        "Return ONLY the complete fixed Blaze code."
                    ),
                },
            ]

    return {
        "seed": seed,
        "ok": False,
        "attempts": max_repairs + 1,
        "error_cat": categorize_error(last_gate, last_diag),
        "last_gate": last_gate,
        "last_diag": last_diag,
        "transitions": transitions,
    }


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Blaze QLoRA Stage 2B synthesis pipeline")
    parser.add_argument("--count", type=int, default=25)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--max-repairs", type=int, default=3)
    parser.add_argument("--model", default="qwen2.5-coder:7b")
    parser.add_argument("--ollama-url", default="http://localhost:11434")
    parser.add_argument("--blaze-bin", default="blaze")
    parser.add_argument("--out-dir", type=Path, default=REPO_ROOT / "data" / "qlora")
    parser.add_argument("--resume", action="store_true", help="Skip seed IDs already completed in out-dir")
    args = parser.parse_args(argv)

    cheatsheet = (REPO_ROOT / "docs" / "BLAZE_CHEATSHEET.md").read_text(encoding="utf-8")
    system_prompt = (
        "You are an expert Blaze systems programmer. Follow the Blaze v1.3.0 Cheatsheet strictly.\n\n"
        f"{cheatsheet}\n"
    )

    args.out_dir.mkdir(parents=True, exist_ok=True)
    clean_path = args.out_dir / "sft_clean.jsonl"
    repair_path = args.out_dir / "sft_repair.jsonl"
    completed_path = args.out_dir / "completed_seeds.jsonl"
    stats_path = args.out_dir / "stats.json"

    all_seeds = generate_seeds(args.count)
    seen_hashes: set[str] = set()
    completed_ids: set[str] = set()

    if args.resume and clean_path.is_file():
        for line in clean_path.read_text(encoding="utf-8").splitlines():
            if line.strip():
                try:
                    rec = json.loads(line)
                    seen_hashes.add(normalize_hash(rec["output"]))
                    completed_ids.add(rec["seed_id"])
                except Exception:
                    pass
    if args.resume and completed_path.is_file():
        for line in completed_path.read_text(encoding="utf-8").splitlines():
            if line.strip():
                try:
                    completed_ids.add(json.loads(line)["seed_id"])
                except Exception:
                    pass

    seeds = [s for s in all_seeds if s.seed_id not in completed_ids]
    if args.resume and completed_ids:
        print(f"Resuming: skipping {len(completed_ids)} completed seed(s), {len(seeds)} remaining.", flush=True)

    lock = threading.Lock()
    stats: Dict[str, Any] = {
        "model": args.model,
        "total_tasks": len(seeds),
        "resumed_skipped": len(completed_ids) if args.resume else 0,
        "passed": 0,
        "first_try_passed": 0,
        "repaired_passed": 0,
        "failed": 0,
        "repair_pairs_saved": 0,
        "duplicates_skipped": 0,
        "by_category": {},
    }
    err_counter: Counter[str] = Counter()

    def write_stats() -> None:
        done = stats["passed"] + stats["failed"]
        attempted_repairs = stats["repaired_passed"] + stats["failed"]
        stats["completed_in_run"] = done
        stats["pass_rate"] = round(stats["passed"] / done, 4) if done else 0.0
        stats["first_try_rate"] = round(stats["first_try_passed"] / done, 4) if done else 0.0
        stats["repair_recovery_rate"] = (
            round(stats["repaired_passed"] / attempted_repairs, 4) if attempted_repairs else 0.0
        )
        stats["top_error_categories"] = err_counter.most_common(10)
        stats_path.write_text(json.dumps(stats, indent=2) + "\n", encoding="utf-8")

    with ThreadPoolExecutor(max_workers=args.workers) as pool, \
         clean_path.open("a", encoding="utf-8") as clean_f, \
         repair_path.open("a", encoding="utf-8") as repair_f, \
         completed_path.open("a", encoding="utf-8") as comp_f:
        futures = [
            pool.submit(
                process_seed,
                s,
                system_prompt,
                args.ollama_url,
                args.model,
                args.max_repairs,
                args.blaze_bin,
            )
            for s in seeds
        ]
        for fut in as_completed(futures):
            out = fut.result()
            seed: TaskSeed = out["seed"]
            with lock:
                cat_stat = stats["by_category"].setdefault(
                    seed.category, {"total": 0, "first_try": 0, "repaired": 0, "failed": 0}
                )
                cat_stat["total"] += 1

                for t in out.get("transitions", []):
                    err_counter[categorize_error(t["failed_gate"], t["diagnostic"])] += 1

                if out["ok"]:
                    code = out["clean_code"]
                    h = normalize_hash(code)
                    stats["passed"] += 1
                    if out["attempts"] == 1:
                        stats["first_try_passed"] += 1
                        cat_stat["first_try"] += 1
                    else:
                        stats["repaired_passed"] += 1
                        cat_stat["repaired"] += 1

                    if h in seen_hashes:
                        stats["duplicates_skipped"] += 1
                    else:
                        seen_hashes.add(h)
                        clean_f.write(
                            json.dumps(
                                {
                                    "seed_id": seed.seed_id,
                                    "category": seed.category,
                                    "instruction": seed.instruction,
                                    "input": "",
                                    "output": code,
                                    "attempts": out["attempts"],
                                }
                            )
                            + "\n"
                        )
                        clean_f.flush()

                    for t in out["transitions"]:
                        repair_f.write(
                            json.dumps(
                                {
                                    "seed_id": t["seed_id"],
                                    "category": t["category"],
                                    "instruction": t["instruction"],
                                    "broken_code": t["broken_code"],
                                    "failed_gate": t["failed_gate"],
                                    "diagnostic": t["diagnostic"],
                                    "fixed_code": t["fixed_code"],
                                }
                            )
                            + "\n"
                        )
                        stats["repair_pairs_saved"] += 1
                    repair_f.flush()
                    tag = f"OK({out['attempts']})"
                else:
                    stats["failed"] += 1
                    cat_stat["failed"] += 1
                    tag = f"FAIL({out['last_gate']})"

                comp_f.write(json.dumps({"seed_id": seed.seed_id, "ok": out["ok"]}) + "\n")
                comp_f.flush()
                write_stats()
                print(f"[{seed.seed_id}] {tag}", flush=True)

    write_stats()
    print(json.dumps(stats, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
