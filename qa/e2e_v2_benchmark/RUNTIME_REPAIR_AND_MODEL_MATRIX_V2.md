# Neuro V2 — Local AI Runtime Repair & RTX 3050 Model Matrix

- **Baseline Commit**: `eeac2550723e1357906d7c3b8e242ded6fb4d881` (`feat/neuro-autonomous-v2`)
- **Hardware**: HP Victus — AMD Ryzen 5 5600H, NVIDIA RTX 3050 Laptop GPU (`4096 MiB` VRAM, Vulkan1), 16 GB RAM, Windows 11, 1× `1920×1080` @ 125% DPI
- **Raw Machine Evidence**: [`local_model_matrix_v2.json`](local_model_matrix_v2.json)
- **Verification Tests**:
  - `cargo test --offline --test runtime_repair_v2_suite` → **3/3 passed** (`1.06 s`)
  - `cargo test --offline --test local_vlm_live_proof_v2` → **1/1 passed** (`57.00 s`, `0` cloud calls, `0` orphan processes)

---

## 1. Root-Cause Audit & Clarification on `llama-server.exe`

The V2 audit identified two real defects in `src/neuronest/models.rs`:
1. `find_llama_server()` accepted any existing file path (including a `0`-byte or truncated binary, or an arbitrary `PATH` binary) without validating PE structure, companion DLLs, or executable liveness.
2. `install_runtime()` returned early when `llama-server.exe` existed on disk, refusing to self-repair a corrupted or truncated runtime.

**Measured host binary clarification**: On the development host, the installed `b13525` binary at `%LOCALAPPDATA%\NeuroNest\runtime\llama-cpp\llama-server.exe` is **10,240 bytes** (not `0` bytes) — a thin upstream PE launcher stub delegating to `llama-server-impl.dll` (`10.65 MiB`) and 29 companion DLLs (`ggml.dll`, `ggml-base.dll`, `ggml-vulkan.dll`, `llama.dll`, etc.), SHA-256 `d142c81ab6d8f7799d039d3e3f36f29b83ea3a00d81e33dd0397c5ec02d6ffc5`. Previous PowerShell scripts rounded size in MB to `0`.

## 2. Permanent Transactional Repair Implemented (`src/neuronest/models.rs`)

- **Static bundle validator (`validate_llama_runtime_static`)**: rejects missing files, `0`-byte / `< 4096 B` binaries, invalid `MZ`/`PE`/machine headers, missing core DLLs (`ggml.dll`, `ggml-base.dll`, `llama.dll`), and thin stubs (`< 512 KB`) missing `llama-server-impl.dll >= 1 MiB`.
- **Bounded liveness probe (`probe_llama_runtime_version`)**: runs `llama-server.exe --version` with a strict 6 s timeout (`1.2.0-dev build 13525 commit a902b6a89`).
- **Transactional install & rollback (`install_runtime_from_archive`)**: acquires `RuntimeInstallLock`, extracts via bounded zip extractor (`<= 512` entries, `<= 512 MiB`, rejects symlinks and `..` path traversal) into `staging/<txn>/`, validates statically + via `--version`, commits to `versions/<version>/`, atomically writes `active_version.json`, and rolls back cleanly to the previous valid version on any failure.
- **No arbitrary `PATH` adoption**: removed untrusted `PATH` fallback from `find_llama_server()`.
- **Post-boot `/v1/models` verification (`probe_loaded_model_id`)**: confirms the loaded model ID after `/health` before reporting ready.
- **Flag verification**: confirmed installed `llama-server.exe --help` supports `--flash-attn auto`, `-ctk q8_0`, `-ctv q8_0`, `--device Vulkan1`, `-ngl`, `--mmproj`, `--image-min-tokens`, `--image-max-tokens`, `--cache-reuse`, and `--reasoning-budget 0`.

---

## 3. Measured Local Model Matrix (RTX 3050 Laptop GPU, 4096 MiB VRAM, Vulkan1)

All four locally installed GGUF models were loaded sequentially through `ModelManager` with `0` cloud requests, measured via `nvidia-smi` before load, at peak inference, and after unload (`55 MiB` desktop baseline before and after every model, `0` orphan `llama-server.exe` processes):

| Model ID | Modality | Load (ms) | Peak VRAM (MiB / 4096) | Warm Text p50 / p95 (ms) | Summary | TrueType OCR (`KX47R`) | Blue Button Grounding | Blue Triangle Grounding | 32×32 Save Icon Grounding | Orphans |
| --- | --- | ---: | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: |
| `holo2-4b-q4_k_s` | Vision + Text | 8,548 | 3,421 (675 headroom) | 263 / 281 | PASS | PASS (1,447 ms) | PASS `{"x":756,"y":348}` (1,082 ms) | PASS `{"x":745,"y":632}` (1,036 ms) | PASS `{"x":596,"y":87}` (1,077 ms) | 0 |
| `qwen2.5-vl-3b-instruct-q4_k_m` | Vision + Text | 12,525 | 3,141 | 174 / 250 | PASS | PASS (1,065 ms) | FAIL (`[689, 154]`) | FAIL (`[642, 329]`) | FAIL (`{"x":512,"y":43}`) | 0 |
| `qwen2.5-1.5b-instruct-q4_k_m` | Text only | 4,524 | 1,129 | 100 / 113 | PASS | N/A | N/A | N/A | N/A | 0 |
| `qwen2.5-0.5b-instruct-q4_k_m` | Text only | 3,717 | 507 | 69 / 90 | PASS | N/A | N/A | N/A | N/A | 0 |

### Model Selection Conclusion

- **`Holo2-4B.Q4_K_S.gguf`** is objectively validated as Neuro's default local multimodal model on 4 GB RTX 3050 laptops: it stays `675 MiB` below the 4096 MiB VRAM ceiling, hits `263 ms` warm text p50, and passed **4/4** visual perception & GUI coordinate grounding tests (including `< 3 px` error on a 32×32 Save icon).
- **`Qwen2.5-VL-3B-Instruct.Q4_K_M`** passed OCR and text summarization but failed **3/3** GUI grounding probes due to non-scalar JSON coordinate formatting and off-target clicks.
- **`Qwen2.5-1.5B` / `0.5B`** provide low-VRAM (`507–1,129 MiB`) and low-latency (`69–100 ms` p50) fallback paths for text-only tasks and ordinary CPU/low-VRAM laptops.
