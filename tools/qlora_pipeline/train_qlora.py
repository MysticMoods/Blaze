"""Stage 2C: 4-bit QLoRA fine-tuning (4 GB RTX 3050 safe) + GGUF Ollama export."""

from __future__ import annotations

import argparse
import inspect
import json
import os
from pathlib import Path
import shutil
import subprocess
from typing import Any, Dict, List


REPO_ROOT = Path(__file__).resolve().parent.parent.parent
LLAMA_CPP_DIR = Path(__file__).resolve().parent / ".llama.cpp"

# Keep HF cache off root `/` onto `/mnt/Projects` workspace disk.
CACHE_BASE = REPO_ROOT / ".cache-qlora"
os.environ.setdefault("HF_HOME", str(CACHE_BASE / "hf"))
os.environ.setdefault("TMPDIR", str(CACHE_BASE / "tmp"))
os.environ.setdefault("PYTORCH_CUDA_ALLOC_CONF", "expandable_segments:True")
CACHE_BASE.joinpath("hf").mkdir(parents=True, exist_ok=True)
CACHE_BASE.joinpath("tmp").mkdir(parents=True, exist_ok=True)


def build_chatml_records(
    clean_path: Path,
    repair_path: Path,
    cheatsheet: str,
) -> List[Dict[str, object]]:
    records: List[Dict[str, object]] = []
    sys_msg = (
        "You are an expert Blaze systems programmer. Always follow the Blaze v1.3.0 specification strictly.\n\n"
        f"{cheatsheet}"
    )

    if clean_path.is_file():
        for line in clean_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            records.append(
                {
                    "messages": [
                        {"role": "system", "content": sys_msg},
                        {"role": "user", "content": row["instruction"]},
                        {"role": "assistant", "content": f"```blaze\n{row['output']}```"},
                    ]
                }
            )

    if repair_path.is_file():
        for line in repair_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            records.append(
                {
                    "messages": [
                        {"role": "system", "content": sys_msg},
                        {"role": "user", "content": row["instruction"]},
                        {"role": "assistant", "content": f"```blaze\n{row['broken_code']}```"},
                        {
                            "role": "user",
                            "content": (
                                f"Fix the Blaze code after `{row['failed_gate']}` error:\n"
                                f"```\n{row['diagnostic']}\n```"
                            ),
                        },
                        {"role": "assistant", "content": f"```blaze\n{row['fixed_code']}```"},
                    ]
                }
            )
    return records


def export_to_ollama(
    merged_dir: Path,
    gguf_dir: Path,
    ollama_name: str,
    cheatsheet: str,
) -> None:
    gguf_dir.mkdir(parents=True, exist_ok=True)
    converter = LLAMA_CPP_DIR / "convert_hf_to_gguf.py"
    if not converter.is_file():
        raise FileNotFoundError(
            f"Missing {converter}. Run tools/qlora_pipeline/setup_venv.sh first."
        )

    f16_gguf = gguf_dir / f"{ollama_name}-f16.gguf"
    q4_gguf = gguf_dir / f"{ollama_name}-q4_k_m.gguf"
    quant_bin = LLAMA_CPP_DIR / "build" / "bin" / "llama-quantize"

    import sys

    if quant_bin.is_file():
        qenv = os.environ.copy()
        qbin_dir = str(quant_bin.parent)
        qenv["LD_LIBRARY_PATH"] = f"{qbin_dir}:{qenv.get('LD_LIBRARY_PATH', '')}"
        subprocess.run(
            [sys.executable, str(converter), str(merged_dir), "--outfile", str(f16_gguf), "--outtype", "f16"],
            env=qenv,
            check=True,
        )
        subprocess.run([str(quant_bin), str(f16_gguf), str(q4_gguf), "Q4_K_M"], env=qenv, check=True)
        final_gguf = q4_gguf
        if f16_gguf.exists():
            f16_gguf.unlink()
    else:
        q8_gguf = gguf_dir / f"{ollama_name}-q8_0.gguf"
        subprocess.run(
            [sys.executable, str(converter), str(merged_dir), "--outfile", str(q8_gguf), "--outtype", "q8_0"],
            check=True,
        )
        final_gguf = q8_gguf

    modelfile = gguf_dir / "Modelfile"
    safe_sys = cheatsheet.replace('"""', "'''")
    modelfile.write_text(
        f"FROM {final_gguf.resolve()}\n"
        "PARAMETER temperature 0.2\n"
        "PARAMETER num_ctx 4096\n"
        f'SYSTEM """You are an expert Blaze systems programmer.\n\n{safe_sys}"""\n',
        encoding="utf-8",
    )
    subprocess.run(["ollama", "create", ollama_name, "-f", str(modelfile)], check=True)
    print(f"Registered Ollama model '{ollama_name}' from {final_gguf}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Train Blaze QLoRA (4 GB VRAM safe) and export GGUF")
    parser.add_argument("--model", default="Qwen/Qwen2.5-Coder-1.5B-Instruct", help="Base HF coder model (1.5B or 3B)")
    parser.add_argument("--data-dir", type=Path, default=REPO_ROOT / "data" / "qlora")
    parser.add_argument("--output-dir", type=Path, default=REPO_ROOT / "models" / "qlora" / "blaze-coder")
    parser.add_argument("--ollama-name", default="blaze-coder")
    parser.add_argument("--epochs", type=int, default=3)
    parser.add_argument("--lr", type=float, default=2e-4)
    parser.add_argument("--max-seq-length", type=int, default=1536)
    parser.add_argument("--skip-gguf", action="store_true")
    args = parser.parse_args()

    cheatsheet = (REPO_ROOT / "docs" / "BLAZE_CHEATSHEET.md").read_text(encoding="utf-8")
    records = build_chatml_records(
        args.data_dir / "sft_clean.jsonl",
        args.data_dir / "sft_repair.jsonl",
        cheatsheet,
    )
    if not records:
        raise SystemExit(f"No training records found in {args.data_dir}")
    print(f"Loaded {len(records)} SFT/repair ChatML records.")

    # Deferred heavy imports so syntax/help work cleanly before .venv-qlora setup
    from datasets import Dataset
    from peft import LoraConfig, PeftModel
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer, BitsAndBytesConfig
    from trl import SFTConfig, SFTTrainer

    bnb_config = BitsAndBytesConfig(
        load_in_4bit=True,
        bnb_4bit_quant_type="nf4",
        bnb_4bit_compute_dtype=torch.float16,
        bnb_4bit_use_double_quant=True,
    )

    tokenizer = AutoTokenizer.from_pretrained(args.model, use_fast=True)
    if tokenizer.pad_token is None:
        tokenizer.pad_token = tokenizer.eos_token

    model = AutoModelForCausalLM.from_pretrained(
        args.model,
        quantization_config=bnb_config,
        device_map="auto",
        torch_dtype=torch.float16,
    )
    model.config.use_cache = False

    lora_config = LoraConfig(
        r=16,
        lora_alpha=32,
        lora_dropout=0.05,
        bias="none",
        task_type="CAUSAL_LM",
        target_modules=["q_proj", "k_proj", "v_proj", "o_proj", "gate_proj", "up_proj", "down_proj"],
    )

    def format_chat(example: Dict[str, object]) -> Dict[str, str]:
        return {"text": tokenizer.apply_chat_template(example["messages"], tokenize=False)}

    ds = Dataset.from_list(records).map(format_chat, remove_columns=["messages"])

    adapter_dir = args.output_dir / "adapter"
    merged_dir = args.output_dir / "merged_fp16"
    gguf_dir = args.output_dir / "gguf"
    args.output_dir.mkdir(parents=True, exist_ok=True)

    sft_params = inspect.signature(SFTConfig.__init__).parameters
    sft_kwargs: Dict[str, Any] = {
        "output_dir": str(adapter_dir),
        "num_train_epochs": args.epochs,
        "per_device_train_batch_size": 1,
        "gradient_accumulation_steps": 8,
        "learning_rate": args.lr,
        "fp16": True,
        "optim": "paged_adamw_8bit",
        "gradient_checkpointing": True,
        "logging_steps": 5,
        "save_strategy": "epoch",
        "lr_scheduler_type": "cosine",
        "report_to": "none",
    }
    if "max_seq_length" in sft_params:
        sft_kwargs["max_seq_length"] = args.max_seq_length
    elif "max_length" in sft_params:
        sft_kwargs["max_length"] = args.max_seq_length
    if "dataset_text_field" in sft_params:
        sft_kwargs["dataset_text_field"] = "text"
    if "warmup_steps" in sft_params and "warmup_ratio" not in sft_params:
        sft_kwargs["warmup_steps"] = 2
    elif "warmup_ratio" in sft_params:
        sft_kwargs["warmup_ratio"] = 0.05

    train_args = SFTConfig(**sft_kwargs)

    trainer_params = inspect.signature(SFTTrainer.__init__).parameters
    trainer_kwargs: Dict[str, Any] = {
        "model": model,
        "train_dataset": ds,
        "peft_config": lora_config,
        "args": train_args,
    }
    if "processing_class" in trainer_params:
        trainer_kwargs["processing_class"] = tokenizer
    elif "tokenizer" in trainer_params:
        trainer_kwargs["tokenizer"] = tokenizer

    trainer = SFTTrainer(**trainer_kwargs)
    trainer.train()
    trainer.model.save_pretrained(str(adapter_dir))
    tokenizer.save_pretrained(str(adapter_dir))

    del trainer, model
    torch.cuda.empty_cache()

    print("Merging LoRA adapter into FP16 weights on CPU/RAM...")
    base = AutoModelForCausalLM.from_pretrained(
        args.model,
        torch_dtype=torch.float16,
        device_map="cpu",
        low_cpu_mem_usage=True,
    )
    merged = PeftModel.from_pretrained(base, str(adapter_dir)).merge_and_unload()
    if merged_dir.exists():
        shutil.rmtree(merged_dir)
    merged.save_pretrained(str(merged_dir), safe_serialization=True)
    tokenizer.save_pretrained(str(merged_dir))

    if not args.skip_gguf:
        export_to_ollama(merged_dir, gguf_dir, args.ollama_name, cheatsheet)
        if merged_dir.exists():
            shutil.rmtree(merged_dir)
            print(f"Cleaned temporary merged FP16 weights at {merged_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
