# Working Memory & Typed Dataflow Report

This report documents NeuroNest's V5 typed working memory, workflow DAG compilation, artifact lineage tracking, and independent destination verification architecture (`src/neuronest/workflow_compiler.rs`).

---

## 1. Architecture Overview

Before V5, multi-step tasks relied solely on rolling LLM prompt history to carry extracted numbers, names, or strings across application switches. Under a 4B local VLM (`Holo2-4B.Q4_K_S`), context transitions between Chrome, Calculator, File Explorer, and Notepad frequently caused:
- Dropped or hallucinated intermediate values.
- Confusion between pre-existing Notepad text (source) and newly pasted text (destination).
- Premature `AlreadySatisfied` exits when target files or windows already contained stale data.

V5 introduces a first-class Rust dataflow layer in `src/neuronest/workflow_compiler.rs`:

```text
User Instruction
       │
       ▼
WorkflowGraph::compile()
  ├─ Nodes: AcquireSource -> ExtractArtifact -> SwitchDestination -> WriteDestination -> VerifyOutcome
  ├─ Edges: TypedArtifact lineage constraints (Required / Optional)
  └─ validate_dag(): Kahn's topological sort + cycle rejection + destination reachability check
       │
       ▼
TypedWorkingMemory (per-task isolated state)
  ├─ initial_document_texts: HashMap<Hwnd/Path, String>  (immutable baseline snapshot)
  ├─ artifacts: Vec<TypedArtifact>                        (browser DOM, Calc UIA, approved file, arithmetic)
  └─ destination_mode: Replace | Append | NewDocument | BrowserForm | ScopedFile
       │
       ▼
verify_independent_destination_outcome()
  └─ Independently reads live disk file / live browser form DOM / live Notepad RichEditD2DPT
```

---

## 2. Core Data Structures & Provenance Rules

1. **`TypedArtifact` (`src/neuronest/workflow_compiler.rs`)**:
   - Captures structured values with explicit provenance: `ArtifactSource` (`BrowserDom`, `CalculatorUia`, `ApprovedLocalFile`, `LiveDocumentEditor`, `ArithmeticVerification`), capture timestamp, source HWND/URL, and normalized text payload.
   - `record_browser_dom_artifacts()` extracts structured key/value pairs, receipt totals, table cells, and headings directly from live CDP DOM snapshots.
   - `record_calculator_uia_artifact()` captures the live Windows Calculator display readout via UIA and cross-checks simple binary expressions with `eval_simple_arithmetic_expr()`.
   - `record_observed_document_artifact()` reads live Notepad `RichEditD2DPT` text via `read_live_editor_text_by_hwnd()` using Win32/UIA rather than trusting clipboard assumptions.
2. **Source-vs-Destination Isolation**:
   - On task start or first window observation, pre-existing destination editor text is recorded in `initial_document_texts` and strictly separated from newly acquired `artifacts`.
   - For `Append` destinations, `verify_independent_destination_outcome()` verifies that **both** the initial prefix (source first-line match) and the newly transferred artifact exist in the live post-write editor text.
   - For `Replace` destinations, it verifies that the new transformed payload is present and differs appropriately from the stale baseline.
   - For `NewDocument` destinations, it checks that the target text exists in the live editor without corrupting the source document.
   - For `ScopedFile` destinations, it reads the target path inside the approved folder directly from disk and verifies exact content match (`CROSS-02` `3/3`, `V5-FLOW-03` verified `sum_v5.txt == "57"`).
   - For `BrowserForm` destinations, it reads live DOM `.value` attributes across target form inputs and confirms `submitted == false` when submit was not requested (`CROSS-03` `3/3`, `V5-FLOW-02` verified `client`, `email`, `city`, `submitted=false`).
3. **Anti-Hallucination Integration (`L06 AlreadySatisfied` Gate)**:
   - In `desktop_agent.rs`, whenever the model outputs `done` or triggers an early-satisfaction heuristic, `verify_independent_destination_outcome()` must return verified evidence before `COMPLETED` is emitted.
   - When required source fields are missing (e.g., unseen `V5-FLOW-04` incomplete invoice missing `Unit Price`), `TypedWorkingMemory` refuses to fabricate values and returns an honest `FAILED` status identifying the missing field (`0` false completion claims).

---

## 3. Measured Impact on Working-Memory-Dependent Tasks

| Benchmark / Case | Dataflow Path Tested | Baseline | V5 Verified Result |
|---|---|---:|---:|
| `CROSS-01` (×3) | Browser DOM → `TypedWorkingMemory` → Notepad Append | Failing/inconsistent | **3 / 3 PASS** (`7.96–10.84 s`) |
| `CROSS-02` (×3) | Calculator UIA + `eval_simple_arithmetic_expr` → Scoped File | Failing/inconsistent | **3 / 3 PASS** (`5.35–6.71 s`) |
| `CROSS-03` (×3) | Approved Local File → Browser Form DOM | Failing/inconsistent | **3 / 3 PASS** (`0.93–1.09 s`) |
| `CROSS-04` (×3) | Browser Directory/Table → Notepad New Document | Failing/inconsistent | **3 / 3 PASS** (`4.90–8.02 s`) |
| `V5-FLOW-02` (unseen) | Approved Folder Contact → Unseen Web Form | N/A (new) | **PASS** (`11.66 s`) |
| `V5-FLOW-03` (unseen) | Calculator (`38 + 19`) → Scoped File `sum_v5.txt` (`57`) | N/A (new) | **PASS** (`5.73 s`) |
| `V5-FLOW-04` (unseen) | Missing Invoice Field → Honest Refusal | N/A (new) | **PASS** (`9.72 s`, `0` false claims) |
| `V5-FLOW-05` (unseen) | Live Notepad Read → Transform → Replace (`approved_v5`) | N/A (new) | **PASS** (`2.48 s`) |
| `HOLD-06` (unseen) | Unseen Browser Receipt (`$207.40`) → Notepad | N/A (held-out) | **PASS** (`10.50 s`) |

---

## 4. Known Boundary & Follow-Up

- **Win11 Tabbed Notepad Session Restore (`WIN-06 trial 3`)**: When multiple historical Notepad tabs containing identical first lines persist across back-to-back trials via Windows 11 session restore, verifying content inside the foreground HWND alone is insufficient if the new tab was not strictly separated from the source tab. Next hardening step: bind destination verification to a newly created HWND/tab handle distinct from the source HWND recorded at task start.
