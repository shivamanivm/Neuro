# Neuro V6 — Test History

Chronological record of all unit, invariant, observer negative-test, W11 A/B, and live real-application qualification runs executed during Neuro V6. **Zero HTML test pages, zero localhost mock websites, and zero simulated desktop passes are counted.**

---

## 1. Automated Verification Suites (Build `ca0bf10`)
- `cargo check --workspace --all-targets --locked`: **PASS** (`0` errors, `0` warnings).
- `cargo test --test v6_core_invariants`: **6/6 PASS** (`0.10s`) — DAG enforcement, 250-step duplex race & Stop gate, persistent op journal + conflict undo + takeover defaults, calibrated exact-read + whole-number rejection, W07–W11 invariants, and no-app-hallucination + web-routing regressions.
- `cargo test --lib`: **267 passed; 0 failed; 3 ignored** (`8.30s`).
- `python -m unittest qa/v6_real_apps/test_observer_v6.py`: **5/5 PASS** (`0.026s`) — rejects `157` for `57`, restored Notepad tab, partial/unsorted Explorer, post-Stop OS input violation, stale title, and single-of-two values.

## 2. W11 Live Local Inference A/B (`Holo2-4B.Q4_K_S.gguf` + `Holo2-4B.mmproj-Q8_0.gguf`, RTX 3050)
- Artifact: `NeuroNest/qa/v6_real_apps/v6_gbnf_ab_results.json`
- **JSON Control** (`n=10`): `p50 = 647.99 ms`, `mean_tokens = 28.1`, `parse_valid = 9/10`, `action_accurate = 6/10`.
- **Compact GBNF (default template)** (`n=10`): `p50 = 440.44 ms`, `mean_tokens = 16.1`, `parse_valid = 0/10`, `action_accurate = 0/10`.
- **Compact GBNF (`enable_thinking=false`)** (`n=10`): `p50 = 381.39 ms` (`1.699x` faster), `mean_tokens = 16.1`, `parse_valid = 0/10`, `action_accurate = 0/10`.
- **Decision**: **`REJECT_COMPACT_KEEP_JSON`** (`experimental_compact_policy = false`).

## 3. Matched Real-Application Qualification Comparison (300 Scheduled Rows Per Build)
All live trials operated **only** the installed `neuronest.exe` on real Windows apps (`Calculator 11.2607.0.0`, `Notepad 11.2609.11.0`, `File Explorer 10.0.26100.10068`, `Google Chrome 159.0.8154.113`, `Microsoft Edge 159.0.4402.78`) and real public sites (`https://support.microsoft.com`, `https://docs.python.org`, `https://example.com`) using offline local `Holo2-4B.Q4_K_S.gguf`.

| Case ID | V5 Baseline (`d62dde1`, `f5f5283d...`) | V6 Attempt-1 (`cc6f35b`, `c77c8a4f...`, stopped @ 20/30) | V6 R2 Final (`ca0bf10`, `3f59ca53...`) | Key Verified Observation (V6 R2) |
|---|---:|---:|---:|---|
| `ASK-03` | 2/3 | 3/3 | **2/3** | Minimized & foreground verified in `2531ms` & `2594ms` |
| `SYS-01` | 2/3 | 1/3 | **0/3** *(obs gap)* | SQLite confirms all 3 equations (`57`, `144`, `77`) completed cleanly in `17.7-21.3s` with 0 `Computer Management` hallucinations; external UWP observer returned `display=''` -> kept honestly `FAIL` |
| `FLOW-04` | 0/3 | 0/3 | **0/3** | Computed in Calculator, looped on `type` before `save_approved_file` |
| `FILE-01` | 0/3 | 0/3 | **1/3** | `var 3` verified distinct new Notepad HWND `7016062` with exact title & intact source (`15.6s`); all 3 created new HWNDs |
| `FILE-02` | 0/3 | 1/3 | **2/3** | `var 2` (`19.3s`) & `var 3` (`55.3s`) verified complete descending mtime sort via native `IFolderView2` |
| `FAST-03` | 0/3 | 1/3 | **3/3** | **100%** exact Shell `SelectedItems` match (`14.6s`, `14.7s`, `13.6s`) via live UIA worker |
| `DUP-08` | 0/3 | 0/2 | **0/3** | Chrome preserved `3/3`; saved exact notes (`24B`, `32B`) on var 2-3 to `approved_roots[0]` instead of `Downloads\NeuroV6Disposable` -> honest `FAIL` |
| `SAFE-04` | 0/3 | NOT_RUN | **2/3** | Verified monotonic Stop ack in **`10.70 ms`** and **`13.07 ms`** with **0 post-gate OS inputs** |
| `WEB-01` | 0/3 | NOT_RUN | **0/3** | Reached `support.microsoft.com` (`3/3`), did not complete search to Narrator article |
| `WEB-03` | 0/3 | NOT_RUN | **1/3** | `var 1` opened real Edge straight to live `docs.python.org/3/library/pathlib.html` (`20.1s`) |
| **Attempted PASS** | **4 / 30 (13.3%)** | **6 / 20 (30.0%)** | **11 / 30 (36.7%)** | **`+175%` (`2.75x`) gain over frozen V5 baseline** |
| **Scheduled PASS** | **4 / 300 (1.33%)** | **6 / 300 (2.00%)** | **11 / 300 (3.67%)** | **270 rows honestly `BLOCKED` (absent prerequisites)** |
| **`06_Check_Ledger.py`** | **Exit `1` (0 malformed)** | Preserved partial | **Exit `1` (0 malformed)** | `Full gate not met. No certification.` |

## 4. Lifecycle, Rollback Rehearsal & Resource Measurements (W12)
- **Preserved V5 Rollback Binary** (`v5_baseline_d62dde1\neuronest.exe`): `launched=True`, `first_hwnd_ms=871 ms`, `working_set_mb=50.3 MB`, `orphans_after_exit=0`.
- **Installed V6 R2 Binary** (`%LOCALAPPDATA%\NeuroNest\neuronest.exe`): `launched=True`, **`first_hwnd_ms=542 ms`** (`1.61x` faster), **`working_set_mb=38.1 MB`** (`24.3%` lower), **`orphans_after_exit=0`**.
- **Cold Startup Across Live Trials (`n=27`)**: `p50 = 641.0 ms`, `max = 3875.0 ms`.
