# Neuro Intelligence Training Dataset Specification

> Hardware verified on target machine: **AMD Ryzen 5 5600H (12 logical CPUs)**, **NVIDIA GeForce RTX 3050 Laptop GPU (4,096 MiB VRAM, 3,962 MiB free, driver 610.91)**, **16 GiB RAM (16,473,231,360 bytes)**, **Python 3.12.10**.
> Note: `torch`, `transformers`, `peft`, `bitsandbytes`, `trl`, and `datasets` are currently **not** installed locally. `scripts/finetune_pipeline.py` runs full schema validation, deduplication, provenance auditing, secret/PII scrubbing, and leakage-free splitting on pure stdlib Python immediately, and cleanly reports missing ML dependencies when executing training.

## Domain Coverage & Target Volumes

| Domain | Target Examples | Key Skills Covered |
| --- | ---: | --- |
| `desktop_operations` | 2,000 | Native Win32/UIA control clicks, window focus/resize, Settings disambiguation, file operations |
| `browser_automation` | 2,000 | CDP DOM actions, search/select/slider/drag, tab handling, auth/CAPTCHA handoff |
| `voice_correction` | 2,000 | Phonetic ASR repairs, hesitations, meta-corrections, EN/HI/Hinglish/TE/KN code-switching, literal dictation protection |
| `complex_planning` | 2,000 | Hierarchical decomposition, 3+ step temporal ordering (`before`/`after`/`do that last`), cross-app dependencies |
| `error_recovery` | 1,500 | Failure classification, strategy switching, loop breaking, stale observation recovery, honest partial stops |
| `email_operations` | 1,000 | Multi-recipient To/CC/BCC, Reply vs ReplyAll vs Forward, DraftOnly vs Send confirmation, untrusted mail isolation |
| `office_applications` | 1,000 | Document editing, reopen verification, spreadsheets, PDFs, preserving unrelated rows/lines |
| `visual_understanding` | 2,000 | Unfamiliar interfaces, small text/icons, spatial grounding, dialog detection, visual diff checks |
| `gaming_controls` | 1,000 | Authorized offline gameplay, playable-state gate, multi-key holds, obstacle recovery, focus-loss stop |

## Mandatory JSONL Record Schema

```json
{
  "domain": "complex_planning",
  "instruction": "Read the latest report after opening Notepad and copying the summary.",
  "response": "{\"action\":\"launch_app\",\"name\":\"Notepad\"}",
  "provenance": "synthetic_verified_eval",
  "license": "Apache-2.0"
}
```

## Privacy & Safety Filtering Rules (Enforced by `scripts/finetune_pipeline.py`)

1. **Rejected sources**: `private_chat`, `private_email`, `screen_recording`.
2. **Secret/PII scrubber**: Rejects any record matching API keys (`nvapi-`, `sk-`, `ghp_`), private key headers, passwords, SSNs, or card numbers.
3. **Deduplication**: SHA-256 normalized `(instruction, response)` deduplication before splitting.
4. **Leakage-free splits**: Deterministic SHA-256 hash-bucket `80% train / 10% val / 10% heldout_test`.
5. **Promotion gate**: No fine-tuned adapter may replace the active model unless it beats the baseline on `heldout_test.jsonl` without accuracy regression (`> 3%`) or latency regression (`> 1.35x P95`).

## Reproducible Commands

```powershell
python scripts/finetune_pipeline.py hardware-check
python scripts/finetune_pipeline.py validate --input path\to\dataset.jsonl --out-dir out\validated
python scripts/finetune_pipeline.py train --config out\train_config.json --dry-run
```
