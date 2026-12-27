# Architecture & Code Quality Audit

- **Dependency Graph**: `frontend` (React 19 + TS + Tailwind v4) → Tauri v2 IPC (`src-tauri/src/lib.rs`) → `deskdive::neuronest` (`router`, `hardware`, `models`, `automation`, `security`, `files`, `voice`, `verification`, `storage`) → `deskdive` native core (`desktop`, `control`, `overlay`, `audio`) + `computer-use` (`780bb89e`).
- **Circular Dependencies**: None detected.
- **Static Indicator Audit** (`TODO`, `FIXME`, `HACK`, `unwrap()`, `expect()`, `mock`, `stub`):
  - 59 baseline hits inspected: 0 `TODO`/`FIXME`/`HACK`/`unimplemented!`/`panic!`.
  - Fixed `mod.rs:439` `.unwrap()` on `decision.model_free` → safe `match`.
  - Replaced panicking mutex `.expect()` calls across `voice.rs`, `models.rs`, `storage.rs`, `mod.rs` with poison-recovering `.unwrap_or_else(|e| e.into_inner())`.
  - Fixed 1 compiler warning (`unused variable: rest` in `mod.rs:723`). Zero compiler warnings on `deskdive::neuronest` and `neuronest`.
- **Lifecycle & Resource Safety**: Added Windows single-instance named mutex (`Local\NeuroNestSingleInstance`), bounded PCM capture buffer (120 s cap), TTS completion cleanup thread, and `RunEvent::Exit` teardown unloading child `llama-server`/TTS processes.
