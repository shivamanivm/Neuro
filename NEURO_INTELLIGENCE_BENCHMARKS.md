# Neuro Intelligence & Skydive Upgrade Benchmarks

> **Environment (measured live)**: AMD Ryzen 5 5600H (12 logical CPUs), NVIDIA GeForce RTX 3050 Laptop GPU (`4096 MiB` VRAM, `3962 MiB` free, driver `610.91`), `16473231360` bytes RAM (~16 GiB), Windows 11, Python `3.12.10`.
> **Honesty notice**: Targets listed in the master directive (`>= 99%` basic desktop, `>= 95%` complex, `< 500 ms` first-action, etc.) are engineering targets, **not** claimed achieved results. No side-by-side live ChatGPT Skydive run was available on this machine.

## Measured Automated Suite Results

| Suite | Passed | Failed | Ignored | Duration | Scope |
| --- | ---: | ---: | ---: | ---: | --- |
| `deskdive` lib unit tests | 278 | 0 | 3 | 7.33 s | Full core engine invariants, zero-hardcoding check, self-correction, ordering, movement |
| `skydive_upgrade_g001_g128` | 7 | 0 | 0 | 0.33 s | `G006`, `G012`, `G013`, `G022–G025`, `G041`, `G043`, `G049`, `G059–G061`, `G069–G080`, `G104–G107` |
| `intelligence_upgrade_suite` | 6 | 0 | 0 | 0.11 s | Hybrid RAG, 6-layer memory, chained self-correction, contradiction guard, adaptive depth, tool schema, experience clustering/calibration, gameplay reactive loop |
| `optimization_upgrades` | 15 | 0 | 7 | 0.36 s | Dual-cursor & structured planner (`G126` fixed), voice DSP, CDP DOM authorization, batch actions, memory scratchpad |
| `v6_core_invariants` | 6 | 0 | 0 | 0.09 s | Strict DAG validation, stop gate, persistent journal, conflict undo, no app hallucination |
| `qualification_integrity` | 6 | 0 | 0 | 0.22 s | Workbook column/sheet order, folder copy/move recursion safety, replacement dir undo |
| `milestone4_accessibility` | 5 | 0 | 0 | 0.10 s | Live Win32 high-contrast labeled overlay, out-of-band stop latency, missing mic, WCAG contracts |
| Frontend build (`tsc && vite build`) | Pass | 0 | 0 | 2.23 s | `dist/assets/index-BI-j7WBD.js` (`378.12 kB`, gzip `105.82 kB`) |
| Workspace executable build | Pass | 0 | 0 | 60.0 s | `target\debug\neuronest.exe` (`46,938,112` bytes, SHA-256 `647DE00BF15F31C3A085074F82C064CDA712F81D1A1E444F7CB87601CDEE3C1B`) |

## Totals

- **Rust automated tests**: **323 passed, 0 failed, 10 ignored** (live CUDA/Whisper/desktop tests explicitly marked `#[ignore]`).
- **Orphan background processes after run**: **0** (`neuronest`, `llama-server`, `whisper-server` all `NONE`).
- **Self-correction latency bound**: verified `< 25 ms` on full chained multi-clause utterance (`analyze_and_correct` completes in sub-millisecond to low-millisecond range offline).
- **Local Hybrid RAG latency**: 4-doc incremental index, conflict detection, duplicate suppression, and injection isolation executed inside `intelligence_upgrade_suite` (`0.11 s` total for all 6 tests including SQLite setup).

## Blocked / Not Yet Measured Live

- Live side-by-side ChatGPT Skydive timing comparison (external product unavailable locally).
- Full QLoRA GPU fine-tuning run (`torch`, `transformers`, `peft`, `bitsandbytes`, `trl`, `datasets` not installed locally).
- Playwright mascot smoke script (`playwright-core` not installed in `frontend/node_modules`).
- Multi-monitor physical live verification (`WIN-006`; single-display environment).
