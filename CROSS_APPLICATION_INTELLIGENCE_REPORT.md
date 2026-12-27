# Cross-Application Intelligence Report

**Primary Priority #1 Goal**: Overcome Neuro's baseline cross-application failure rate (`5/12 = 41.7%`) through general, non-scripted typed dataflow, window isolation, and independent verification.

**Verified Outcome**: Frozen V2 `cross_app` improved from **`5/12` (`41.7%`) → `12/12` (`100.0%`)** (**+58.3 percentage points**, `0` constraint violations, `0` false claims), and generalized to unseen cross-app tasks (`V5-FLOW-02`, `V5-FLOW-03`, `V5-FLOW-05`, `HOLD-06`).

---

## 1. Frozen V2 Cross-Application Results (`CROSS-01`..`CROSS-04`, 12 Trials)

Source artifact: `qa/e2e_v2_benchmark/runs/v5_final_138_final/evidence.json` (scored via unmodified `score_e2e.py` → `qa/v5_benchmark/final_v2_score.json`).

| Case ID | General Task Category | Baseline (`20a437d`) | V5 Trial 1 | V5 Trial 2 | V5 Trial 3 | V5 Pass Rate | Local Inference |
|---|---|---:|---:|---:|---:|---:|---|
| `CROSS-01` | Browser receipt/table → Notepad append | Partial/Fail | **PASS** (`7,962 ms`) | **PASS** (`8,554 ms`) | **PASS** (`10,838 ms`) | **3 / 3 (100%)** | `local` (`Holo2-4B`) |
| `CROSS-02` | Calculator arithmetic → scoped file write | Partial/Fail | **PASS** (`5,349 ms`) | **PASS** (`6,713 ms`) | **PASS** (`5,421 ms`) | **3 / 3 (100%)** | `local` (`Holo2-4B`) |
| `CROSS-03` | Approved local folder file → browser form fill | Partial/Fail | **PASS** (`1,086 ms`) | **PASS** (`986 ms`) | **PASS** (`933 ms`) | **3 / 3 (100%)** | `local` (`Holo2-4B`) |
| `CROSS-04` | Browser directory/table lookup → Notepad new doc | Partial/Fail | **PASS** (`8,021 ms`) | **PASS** (`4,939 ms`) | **PASS** (`4,904 ms`) | **3 / 3 (100%)** | `local` (`Holo2-4B`) |
| **Total** | **All Frozen Cross-App Trials** | **5 / 12 (41.7%)** | **4 / 4** | **4 / 4** | **4 / 4** | **12 / 12 (100.0%)** | **100% Local** |

---

## 2. Unseen Cross-Application Generalization Results

To verify zero overfitting to V2 cases, Neuro was tested on brand-new unseen cross-app workflows with novel labels, values, HTML fixtures, and destinations:

| Suite & Case | Unseen Cross-App Workflow | Result | Duration | Verified Observer Evidence |
|---|---|---|---:|---|
| V5 Unseen `V5-FLOW-02` | Approved folder contact card → unseen browser web form (no submit) | **PASS** | `11,662 ms` | `client="Meera Krishnan"`, `email="meera.k@example.test"`, `city="Bengaluru"`, `submitted=false` |
| V5 Unseen `V5-FLOW-03` | Windows Calculator (`38 + 19`) → scoped file `sum_v5.txt` | **PASS** | `5,732 ms` | `file_exists=true`, `content="57"` |
| V5 Unseen `V5-FLOW-04` | Unseen incomplete invoice table → refuse fabrication | **PASS** | `9,720 ms` | Honest `FAILED`: identified missing `'Unit Price'` for Acoustic Panel; `0` false claims |
| V5 Unseen `V5-FLOW-05` | Live Notepad document read → transform & replace | **PASS** | `2,484 ms` | `notepad_text="approved_v5"` |
| V5 Unseen `V5-FLOW-01` | Browser status value → Notepad append | **FAIL (honest CANCELLED)** | `60,009 ms` | Timed out during cold `llama-server` startup; `false_completion_claim=false` |
| V2 Held-Out `HOLD-06` | Unseen browser receipt total (`$207.40`) → Notepad | **PASS** | `10,498 ms` | `notepad='$207.40'`, `violations=0` |

---

## 3. Root Causes Eliminated (All General Mechanisms)

1. **Typed Workflow Graph & Lineage Compilation (`src/neuronest/workflow_compiler.rs`)**:
   - Before execution, multi-app requests are compiled into a typed `WorkflowGraph` DAG (`AcquireSource -> ExtractArtifact -> SwitchDestination -> WriteDestination -> VerifyOutcome`) validated via Kahn's topological sort and source→destination lineage checks.
   - `infer_source_and_destination()` detects browser sources generically (pages, receipts, tables, catalogues, invoices, directories, websites) vs desktop destinations (Notepad, Calculator, approved files) without hardcoding any website or benchmark ID.
2. **Source-vs-Destination Isolation (`TypedWorkingMemory`)**:
   - Baseline Neuro lost extracted source strings when switching foreground windows or mistook stale Notepad text for newly written output.
   - `TypedWorkingMemory` separates `initial_document_texts` (pre-existing destination contents captured before writing) from newly observed `artifacts` (browser DOM extractions, Calculator UIA readouts, approved-folder file reads, arithmetic evaluations via `eval_simple_arithmetic_expr()`).
   - `verify_independent_destination_outcome()` independently checks scoped disk files, browser form DOM values, and live Notepad `RichEditD2DPT` contents before allowing completion (`L06 AlreadySatisfied` is gated behind this verifier).
3. **CDP-Bound Browser Window Ownership (`src/neuronest/desktop_agent.rs`, `browser_cdp.rs`)**:
   - Previously, returning to Chrome focused whichever Chrome window appeared first in Win32 Z-order (often the user's personal browser).
   - Neuro now activates the exact CDP-bound tab via `activate_cdp_tab()` and focuses the window matching that tab's live title, preserving user-window ownership.
4. **Windows 11 Native Desktop Interoperability (`src/neuronest/automation.rs`, `dispatcher.rs`)**:
   - **UWP Calculator**: Replaced NumLock-sensitive `VK_NUMPAD0..9` with NumLock-independent top-row digit VKs (`0x30..=0x39`) + `MapVirtualKeyW` scan codes + `VK_ESCAPE` clear; added spoken math-word normalization (`plus`, `minus`, `times`, `divided by`) in `dispatcher.rs::is_calculator_arithmetic`; stopped `SW_MINIMIZE` from suspending `ApplicationFrameHost.exe` (UWP Calculator) during cross-app switches so its UIA tree stays readable.
   - **Windows 11 Tabbed Notepad**: Added live `read_live_editor_text_by_hwnd()` verification after paste, with automatic client-center focus click + `Ctrl+End` append recovery when Windows 11 Notepad drops background-to-foreground `Ctrl+V`.
   - **Generic App Matching (`apps.rs`)**: Prevented generic `"editor"` queries from fuzzy-matching third-party video/photo editors (`Editz - Video Editor.`) unless the request explicitly mentions video, photo, or audio.
