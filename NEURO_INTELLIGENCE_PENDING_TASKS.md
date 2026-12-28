# Neuro Intelligence & Skydive Upgrade — Pending Tasks & Verified Blockers

## Completed & Verified in This Session (Code + Automated Suites)
- Voice-to-action parity, final-utterance STT error surfacing (`G033`), literal dictation preservation (`G035`), queue overflow surfacing (`G034`), unified confirmation wording (`G036`).
- Meta-correction stripping (`"I said to..."`, `"I set to..."`), 3+ step temporal ordering (`before`/`after`/`do that last`/`first`), chained mid-sentence self-repair, EN/HI/Hinglish/TE/KN particle repairs (`G041`, `G043`, `G045`, `G049`).
- Windows Settings disambiguation against IDE/browser windows and `neuronest.exe`.
- Physical keyboard takeover (`WH_KEYBOARD_LL` + `NEURONEST_INPUT_EXTRA_INFO` tagging, `G006`), `action_speed` cadence scaling on pointer glide and typing (`G013`), and resolved `pause_on_mouse_move` legacy test conflict (`G126`).
- 1,000 ms double-Escape monitor with full host voice-queue clearing (`G005`, `G016`) and dynamic Win32 global shortcut show/hide toggle + conflict reporting (`G014`, `G015`).
- Zero-false-completion Execute-mode gate (`G048`, `G052`, `G053`, `G057`), structured multi-recipient quote-safe `MailSpec` + `MailMessageInspected` (`G070–G080`), abbreviation/dot-filename-safe checklist splitting (`G060`), standing instructions & preferred-app routing (`G012`, `G069`), and resumable SQLite checkpoints (`G059`, `G061`).
- Multi-word game identity & editor denylist (`G104`, `G105`), simultaneous multi-key movement holds with RAII release (`G106`, `G107`), and real-time reactive gameplay loop + obstacle recovery (`gameplay_loop.rs`).
- Multi-item concurrent annotations, custom colors, per-ID & natural-language selective dismissal (`G022–G025`, `G027`).
- Floating pill upgrades (`FloatingPill.tsx`, preserving 3D diamond-armored mascot & `saluteAt` sword salute): mid-task typed steering (`G002`), always-reachable Stop (`G004`), in-place selectable/copyable response card (`G010`), separated TTS silence vs mic toggle (`G011`), `Ctrl+Shift+M` mute (`G017`), Hide vs Quit + mode/voice-language quick controls (`G018`, `G050`), expandable untruncated confirmation details (`G121`), Home checkpoint Resume (`G061`), and Settings standing rules + shortcut conflict feedback (`G012`, `G015`).
- Local Hybrid RAG (`local_rag.rs`), Six-Layer Memory (`memory.rs`), Adaptive Reasoning Depth & Contradiction Guard (`intelligence.rs`), Typed 30-Tool Schema Registry (`tool_schema.rs`), Controlled Experience Learning & Calibration (`experience_loop.rs`), and Dataset/QLoRA Pipeline (`scripts/finetune_pipeline.py`).

## External Prerequisites / Blocked Items (Honest Status)
1. **Local Python ML Training Dependencies**: `torch`, `transformers`, `peft`, `bitsandbytes`, `trl`, `datasets` are NOT installed in local Python 3.12.10. Pure-stdlib validation, dedup, PII scrubbing, and leakage-free splitting work immediately; actual QLoRA GPU fine-tuning requires installing those packages (and a >= 12 GiB GPU for full 4B adapters).
2. **Playwright Visual Mascot Smoke Test**: `playwright-core` is not installed in `C:\Users\shiva\Neuro\frontend\node_modules` — `scripts/assistant-motion-smoke.cjs` could not run without installing it.
3. **Second Physical Monitor (`WIN-006`)**: Single 1920x1080 display environment; multi-monitor negative-coord behavior is unit-tested via `clamp_to_virtual_bounds` but requires a second display for physical live verification.
4. **Live Authenticated External Mail / Online Services**: By policy (`START_NEURO_UPGRADE.md` Section 5), no real messages are sent to real contacts and no real purchases are executed. Use disposable fixtures/profiles.
5. **Live Head-to-Head Skydive Comparison**: No direct OpenAI ChatGPT Skydive desktop session is available locally for matched side-by-side latency/accuracy timing. Do NOT claim Skydive parity without matched independent evidence.

## Next Recommended Engineering Actions
1. Run `cargo build --locked --workspace --features tauri/custom-protocol -j 4` and verify live desktop E2E scenarios in an isolated disposable profile (`NEURONEST_DATA_DIR`).
2. Populate licensed, non-private JSONL examples matching `qa/intelligence/DATASET_SPEC.md` and run `python scripts/finetune_pipeline.py validate`.
3. Add a lightweight UI panel in `SettingsPage.tsx` exposing `index_knowledge_folder`, `get_knowledge_stats`, `get_failure_clusters`, and `get_experience_calibration`.
4. Expand real-world live voice recordings across EN/HI/Hinglish/TE/KN to empirically calibrate `experience_loop::compute_calibration_metrics` ECE and Brier score.
