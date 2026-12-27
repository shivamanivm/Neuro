# Model & Inference Runtime Compatibility Report (HP Victus RTX 3050 4 GB)

Measured directly via `nvidia-smi`, `Win32_ComputerSystem`, Python `importlib`, and filesystem inspection of `%LOCALAPPDATA%\NeuroNest\` on `2026-12-25`.

## 1. Verified Host Hardware

- **System:** HP Victus by HP Gaming Laptop `15-fb0xxx`
- **CPU:** AMD Ryzen 5 5600H (6 cores / 12 threads)
- **GPU:** `NVIDIA GeForce RTX 3050 Laptop GPU`, driver `610.91`, **`4096 MiB` total VRAM (`3918 MiB` free at idle, `45 MiB` used)**
- **System RAM:** `16,473,231,360` bytes (`15.34 GiB`)
- **Displays:** `1` physical display (`\\.\DISPLAY1`, `1920×1080` physical @ `125%` DPI scaling = `1536×864` logical)
- **Installed Python Packages Probed:** `onnxruntime = True`, `numpy = True`; `playwright = False`, `sherpa_onnx = False`, `silero_vad = False`, `torch = False`, `faster_whisper = False`, `sounddevice = False`.

## 2. Installed Local Models & RTX 3050 4 GB VRAM Fit Matrix

| Artifact on Disk (`%LOCALAPPDATA%\NeuroNest\models\`) | File Size (MB) | Role | 4 GB VRAM Feasibility | Compatibility Verdict |
|---|---:|---|---|---|
| `Holo2-4B.Q4_K_S.gguf` + `Holo2-4B.mmproj-Q8_0.gguf` | `2481.6 + 432.9 = 2914.5 MB` | Primary GUI visual grounding (Qwen3-VL-4B-Thinking derivative) | **Fits on RTX 3050 4 GB** with bounded context (`<= 4096` tokens) and adaptive image resolution (`<= 960px` long edge) | **Recommended Primary Local VLM** (requires valid `llama-server.exe`) |
| `qwen2.5-vl-3b-instruct-q4_k_m.gguf` + `mmproj` | `1840.5 + 805.6 = 2646.1 MB` | Lightweight visual grounding fallback | **Fits comfortably** (`~1.2 GB` headroom for KV cache) | **Compatible Local VLM Fallback** |
| `qwen2.5-0.5b-instruct-q4_k_m.gguf` | `468.6 MB` | Ultra-fast local text parsing / recovery | **Fits easily** on GPU or CPU | **Compatible Fast Local Text** |
| `qwen2.5-1.5b-instruct-q4_k_m.gguf` | `1065.6 MB` | Routine local planning & slot repair | **Fits easily** (`~2.8 GB` VRAM headroom) | **Compatible Routine Local Text** |
| `qwen2.5-3b-instruct-q4_k_m.gguf` | `2007.4 MB` | Stronger local text reasoning | **Fits on RTX 3050 4 GB** (cannot run resident simultaneously with Holo2-4B in 4 GB VRAM) | **Compatible Single-Resident Local Text** |
| `ui-tars-1.5-7b-q4_k_m.gguf` + `mmproj` | `4466.1 + 816.5 = 5282.6 MB` | Heavy 7B GUI grounding | **EXCEEDS 4096 MiB VRAM** (requires partial CPU offload via `-ngl`, increasing latency) | **Hybrid CPU/GPU Offload Only** |
| `ggml-small-q5_1.bin` | `181.3 MB` | Local offline multilingual Whisper STT | **Runs on CPU OpenBLAS** (`0 MB` VRAM conflict with Holo2-4B) | **Verified Active** (`warm_p50_ms = 1877.5 ms` in `v3_small_repaired_dsp.json`) |
| `ggml-large-v3-turbo-q5_0.bin` | `547.4 MB` | High-accuracy multilingual Whisper STT | **CPU OpenBLAS** (slower latency on CPU; VRAM-free) | **Installed Optional High-Accuracy STT** |
| ShowUI-2B 4-bit (from research) | Not downloaded | Candidate low-cost visual fallback | Estimated ~1.5–1.8 GB VRAM (requires CUDA AWQ / PyTorch not installed) | **Not Tested Locally (Python CUDA stack absent)** |
| Sherpa-ONNX Zipformer + Silero VAD (from research) | `onnxruntime` installed; `sherpa_onnx` & models not installed | Streaming `< 300 ms` partial ASR + low-overhead VAD | CPU-only (`~100–250 MB` RAM, `0 MB` VRAM) | **Recommended Next Voice Runtime Upgrade** (Apache-2.0 / MIT) |
| NVIDIA Nemotron BYOK (`nvidia/nemotron-3.5-lightning-30b-a3b`) | Cloud opt-in | Complex unfamiliar planning & bounded escalation | `0 MB` local VRAM | **Opt-In Verified Earlier (`453–851 ms` text); currently disabled in offline-first DB (`ai_provider = "local"`)**; note external NVIDIA image endpoint previously returned `HTTP 503` |

## 3. Critical Runtime Audit Finding

- **`%LOCALAPPDATA%\NeuroNest\runtime\llama-cpp\llama-server.exe` is `0 bytes` on disk!**
  - Meanwhile, `%LOCALAPPDATA%\NeuroNest\runtime\whisper-cpp\Release\whisper-server.exe` (`0.7 MB`) is intact.
  - Because `llama-server.exe` is `0 bytes` in the active install folder and `ollama` is not on `PATH`, Neuro did NOT fabricate local GGUF inference benchmarks; reinstalling a verified CUDA-enabled `llama-server.exe` build into `%LOCALAPPDATA%\NeuroNest\runtime\llama-cpp\` will immediately activate the installed `Holo2-4B.Q4_K_S.gguf` and `qwen2.5-*` models on the RTX 3050.
- **License & Provenance Discipline:** All integrated Rust code was written cleanly in-tree; no upstream source code was copied from Microsoft UFO (MIT), UI-TARS (Apache-2.0, archived Nov 2026), ShowUI (Apache-2.0), Playwright (Apache-2.0), Sherpa-ONNX (Apache-2.0), or Silero VAD (MIT).
