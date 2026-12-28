# Neuro Advanced Local AI Intelligence Architecture

This document describes the integrated intelligence architecture running inside `C:\Users\shiva\Neuro` (`deskdive` Rust engine + Tauri v2 host + React/TypeScript frontend), preserving the existing local model setup (`Holo2-4B Q4_K_S` + `mmproj-Q8_0` on `127.0.0.1:11435`, Whisper on `127.0.0.1:8178`, opt-in NVIDIA Nemotron BYOK).

## End-to-End Intelligence Pipeline

```mermaid
flowchart TD
    U["Voice or Typed Instruction"] --> SC["self_correct.rs\nMeta-corrections, Chained Repairs,\nEN/HI/Hinglish/TE/KN, 3+ Step Ordering"]
    SC --> CD["intelligence.rs\nContradiction Detection &\n4-Level Adaptive Reasoning Depth"]
    CD --> TC["task_contract.rs + session.rs\nMailSpec, Game Disambiguation,\nPreferences, Quote/Dot-Safe Splitting"]
    TC --> CTX["Context Enrichment\n6-Layer Memory + Local Hybrid RAG\n(BM25 + Dense + RRF) + Recovery Hints"]
    CTX --> WG["workflow_compiler.rs + task_graph.rs\nStrict DAG Validation"]
    WG --> LOOP["desktop_agent.rs\nObserve -> Plan -> Execute -> Verify -> Recover"]
    LOOP --> TS["tool_schema.rs\nTyped Validation & Alias Repair"]
    TS --> AD["dispatcher.rs + PermissionEngine\nSingle Policy & Input Gate"]
    AD --> OS["Windows UIA / Win32 / Chrome CDP /\nApproved Files / Multi-Key Gameplay"]
    OS --> VER["verifier_v4.rs + Anti-False-Completion\nIndependent Post-Action Proof"]
    VER --> EXP["experience_loop.rs + skills_v5.rs\nRedacted Experiences, Failure Clustering,\nCalibration & Held-Out Skill Gate"]
```

## Implemented Subsystems & Production Wiring

| Subsystem | Module(s) | Live Wiring |
| --- | --- | --- |
| Reasoning Depth & Contradiction Guard | `src/neuronest/intelligence.rs` | `desktop_agent.rs` (`select_reasoning_depth`, `detect_instruction_contradictions`) |
| Hybrid Local RAG (Offline) | `src/neuronest/local_rag.rs` + `storage.rs` | `desktop_agent.rs` prompt context + Tauri commands (`index_knowledge_folder`, `search_local_knowledge`, `get_knowledge_stats`, `clear_knowledge_index`) |
| Six-Layer Memory System | `src/neuronest/memory.rs` + `storage.rs` | `Immediate`, `Working`, `Episodic`, `Semantic`, `Procedural`, `Personalized`; layer-weighted recency ranking, `private_session_mode` blocking, secret refusal, selective layer forgetting |
| Self-Correction & Ordering | `src/neuronest/self_correct.rs` | Meta-correction stripping, chained mid-sentence repair, 3+ step `before`/`after`/`do that last`, EN/HI/Hinglish/TE/KN, literal dictation protection |
| Structured Mail & Preferences | `src/neuronest/task_contract.rs` + `SettingsPage.tsx` | Multi-recipient To/CC/BCC, Reply vs ReplyAll vs Forward, DraftOnly, `MailMessageInspected`, standing instructions & preferred-app override |
| Tool Schema Registry | `src/neuronest/tool_schema.rs` | Typed 30-tool registry, alias normalization, numeric coercion, bounds checks, unknown-tool rejection |
| Error Recovery & Anti-False-Completion | `src/neuronest/recovery_v4.rs`, `verifier_v4.rs`, `desktop_agent.rs` | Hard Execute-mode zero-mutation refusal, `MailMessageInspected` proof, bounded oscillation recovery, resumable SQLite checkpoints (`HomePage.tsx`) |
| Controlled Learning & Calibration | `src/neuronest/experience_loop.rs` + `skills_v5.rs` | `desktop_agent.rs` run-exit recording, `(failure_kind, app_family)` clustering, Brier/ECE calibration, regression rollback gate, Tauri commands |
| Real-Time Gameplay Intelligence | `src/neuronest/gameplay_loop.rs` + `dispatcher.rs` + `automation.rs` | Multi-word game identity, editor denylist, simultaneous multi-key holds with RAII release, focus-loss stop, stall/obstacle recovery |
| Screen Annotations & Host Controls | `src/neuronest/overlay_bridge.rs` + `FloatingPill.tsx` + `lib.rs` | Multi-item concurrent annotations, color syntax, per-ID & NL selective dismissal, typed mid-task steering, always-reachable Stop, TTS/mic split, `Ctrl+Shift+M`, global shortcut toggle/rebind, 1,000 ms double-Escape |
| Fine-Tuning Pipeline | `scripts/finetune_pipeline.py` + `qa/intelligence/DATASET_SPEC.md` | Pure-stdlib validation, dedup, PII/secret scrubbing, leakage-free 80/10/10 splits, hardware-aware QLoRA config |
