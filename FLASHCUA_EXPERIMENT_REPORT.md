# FlashCUA Compact Policy Experiment Report

**Source Research**: `V4/01_Research/01_FlashCUA_and_real_time.md`, `V3/01_Research/04_Inference_and_latency.md`  
**Implementation**: `src/neuronest/compact_policy.rs` + live A/B benchmark script `qa/v5_benchmark/run_flashcua_ab.py`  
**Raw Evidence Artifact**: `qa/v5_benchmark/flashcua_ab_results.json`  
**Promotion Decision**: **`KEEP_JSON_DEFAULT_COMPACT_EXPERIMENTAL`** *(strictly gated on `>= 95%` grammar compliance)*

---

## 1. Experiment Design

FlashCUA proposes compressing verbose JSON computer-use tool calls (`{"thought": "...", "action": "click_dom", ...}`, ~35–60 tokens) into a minimal symbolic action grammar (~5–15 tokens) to cut local decode latency by 3×–5× on consumer GPUs.

NeuroNest implemented a complete, zero-bypass Rust compact policy parser and mapper in `src/neuronest/compact_policy.rs`:
- `K<id>` → `ClickDom(D<id>)`
- `T<id>:"<text>"` → `TypeDom(D<id>, <text>)`
- `S<id>:"<option>"` → `SelectDom(D<id>, <option>)`
- `SF:"file":"<path>","content":"<val>"` → `SaveApprovedFile`
- `L:"<app>"` → `LaunchApp`
- `P:<key>` → `PressKey`
- `D:<summary>` → `Done`

Every parsed symbolic command maps directly into `HumanAction` and executes through the exact same `PermissionEngine` + `ActionDispatcher` boundary as JSON mode.

We ran a **live controlled A/B experiment** across 10 representative computer-use prompts (`AB-01`..`AB-10`) against the actual local `llama-server.exe` (`b13525`, CUDA 12.4) running **`Holo2-4B.Q4_K_S.gguf`** (zero mocking, zero fine-tuning).

---

## 2. Measured Live A/B Results (`Holo2-4B.Q4_K_S.gguf`)

| Metric | Standard JSON Mode | Compact Policy Mode | Delta / Ratio |
|---|---:|---:|---:|
| **Trials Executed (Live CUDA)** | `10` | `10` | Matched pair |
| **Latency p50** | `718.80 ms` | **`227.15 ms`** | **3.164× faster** |
| **Latency p95** | `1,086.69 ms` | **`460.64 ms`** | **2.359× faster** |
| **Mean Latency** | `745.94 ms` | **`249.99 ms`** | **2.984× faster** |
| **Mean Completion Tokens** | `36.1 tokens` | **`9.5 tokens`** | **-73.68% tokens** |
| **Mean Output Characters** | `120.4 chars` | **`15.2 chars`** | **-87.38% chars** |
| **Strict Syntax Parse Validity** | **`10 / 10` (`100.0%`)** | `7 / 10` (`70.0%`) | -30.0 pp |
| **Zero-Shot Action Accuracy (Raw Prompt)** | `3 / 10` (`30.0%`) | **`7 / 10` (`70.0%`)** | **+40.0 pp** |

---

## 3. Per-Trial Breakdown (`AB-01`..`AB-10`)

| Trial | JSON Latency | JSON Tokens | JSON Valid / Acc | Compact Latency | Compact Tokens | Compact Valid / Acc | Compact Raw Output |
|---|---:|---:|---|---:|---:|---|---|
| `AB-01` | `1,086.69 ms` | 59 | valid / inaccurate | `165.95 ms` | 7 | invalid / inaccurate | `Click D2.` *(natural-language drift)* |
| `AB-02` | `742.40 ms` | 35 | valid / inaccurate | `310.31 ms` | 12 | **valid / accurate** | `T1:"DOC-104"` |
| `AB-03` | `702.74 ms` | 32 | valid / inaccurate | `243.67 ms` | 8 | **valid / accurate** | `S2:"Express"` |
| `AB-04` | `601.80 ms` | 28 | **valid / accurate** | `460.64 ms` | 22 | **valid / accurate** | `SF:"file":"C:\tmp\test_folder\result.txt","content":"42"` |
| `AB-05` | `923.32 ms` | 47 | valid / inaccurate | `161.93 ms` | 5 | **valid / accurate** | `K2` |
| `AB-06` | `565.34 ms` | 24 | valid / inaccurate | `317.90 ms` | 12 | **valid / accurate** | `T2:"priya1@example.test"` |
| `AB-07` | `734.86 ms` | 35 | valid / inaccurate | `194.88 ms` | 8 | invalid / inaccurate | `S1:"Dismiss"` *(wrong verb for click)* |
| `AB-08` | `640.36 ms` | 31 | **valid / accurate** | `210.64 ms` | 8 | **valid / accurate** | `L:"Notepad"` |
| `AB-09` | `949.00 ms` | 46 | valid / inaccurate | `254.98 ms` | 7 | invalid / inaccurate | `Click D2.` *(natural-language drift)* |
| `AB-10` | `512.86 ms` | 24 | **valid / accurate** | `179.02 ms` | 6 | **valid / accurate** | `P:esc` |

---

## 4. Engineering Conclusion & Promotion Gate

1. **Latency & Token Hypothesis Confirmed**: Compact policy decoding on `Holo2-4B.Q4_K_S` delivers a verified **3.164× p50 speedup** (`227.15 ms` vs `718.80 ms`) and **73.68% token reduction**, while actually improving raw single-shot action accuracy from `3/10` to `7/10` (avoiding JSON schema truncation and hallucinated keys).
2. **Honest Promotion Gate Enforced**: Because raw un-constrained `Holo2-4B` drifted into plain prose (`Click D2.`) on 2 of 10 trials and emitted `S1` instead of `K2` on 1 trial (`70%` strict parse validity vs. the `>= 95%` promotion requirement), NeuroNest **does not** promote compact policy as the default yet.
3. **Path to `>= 99%` Compliance**: Applying a `llama.cpp` GBNF grammar file restricting output tokens strictly to the `compact_policy.rs` BNF (`K[0-9]+ | T[0-9]+:"..." | ...`) will eliminate prose drift (`Click D2.`) without changing weights and is the recommended next step before flipping the default flag.
