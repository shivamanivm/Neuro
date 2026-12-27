# Local Multimodal Vision AI Runtime & Benchmark Report

- **Date**: 2026-12-20
- **Runtime**: Official `ggml-org/llama.cpp` `b13525` (`llama-b13525-bin-win-vulkan-x64.zip`, 29.7 MB, MIT)
- **Host Hardware**: Windows 11 x86_64, 12 logical cores, 15.6 GB RAM (`Advanced` profile), `Vulkan0: AMD Radeon(TM) Graphics (7705 MiB free)` + `Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3367 MiB free)`
- **Managed Server Flags**: `--host 127.0.0.1 --port 11435 -c 4096 -np 1 --mmproj <path> --image-max-tokens 768` (automatic Vulkan VRAM auto-fit with CPU `-ngl 0 --no-mmproj-offload` fallback)
- **Privacy Boundary**: Strictly loopback `http://127.0.0.1:11435/v1` (zero external network calls during inference)

## Local Vision Models Benchmarked Live on Windows 11

| Model | Combined Size (GGUF + mmproj) | Download Time | Backend Loaded | Measured Latency (Intent / Vision) | Live Observed Behavior |
| --- | --- | --- | --- | --- | --- |
| `Qwen2.5-VL-3B-Instruct` (`Q4_K_M` + `mmproj-Q8_0`, **Default Laptop Vision+Tool Model**) | **2.58 GiB** (`1.93` + `0.84` GB, SHA-256 `d02fe9b6...`) | 128.8 s | Vulkan GPU (`-ngl 99`) | **0.7–1.2 s** text-only Intent / **~2.2–3.0 s** `896×504` Vision | Fits fully in consumer laptop VRAM; powers `< 3 s` hands-free app/URL control with 0 screenshots and on-demand visual page interaction. Verified live on all 4 accessibility workflows (see table below). |
| `UI-TARS-1.5-7B` (`Q4_K_M` + `mmproj-Q8_0`, **Optional High-Accuracy GUI Model**) | **5.16 GiB** (`4.68` + `0.85` GB, SHA-256 `3233f143...`) | 276.5 s | Vulkan GPU (`auto`, `-np 1`) | **~7.8–12.5 s** text-only / **~7.5–12.5 s** `896×504` Vision | Specialized ByteDance GUI VLM; stronger visual spatial grounding on complex dense pages, but exceeds `< 3 s` latency target on 4 GB VRAM laptops due to partial CPU spill. Selectable anytime in Local Models. |
| `Qwen2.5-0.5B-Instruct` (`Q4_K_M`, text-only baseline) | **468.6 MB** (SHA-256 `74a4da8c...`) | — | Vulkan GPU | **145 ms** warm text | Retained as clearly labeled non-visual fallback; blocked from visual screen observation (`VisionModelRequired`). |

## Live Accessibility-First Hands-Free Windows 11 Workflow Verification (`Qwen2.5-VL-3B-Instruct`, Zero Hardcoding)

| Workflow | User Instruction | Warm Duration | Screenshots | Observed Real Windows 11 Outcome |
| --- | --- | --- | --- | --- |
| **W1** | `"open microsoft store"` | **1.72 – 1.88 s** (`< 3 s` ✅) | **0** | Dynamically resolved `Microsoft Store` from 113 live Windows `Get-StartApps` entries (`Microsoft.WindowsStore_8wekyb3d8bbwe!App`), launched UWP Store (`fg='Microsoft Store'`), verified screenshot `qa/screenshots/live_w1_microsoft_store.jpg`, never opened Chrome/Brave. |
| **W2** | `"open youtube"` | **1.52 – 2.29 s** (`< 3 s` ✅) | **0** | Called `open_url("https://www.youtube.com/")`, honored Windows Registry default HTTPS browser (`msedge.exe --new-tab`), opened brand-new tab without overwriting prior tabs, verified `qa/screenshots/live_w2_youtube.jpg`. |
| **W3** | `"open youtube and play a relaxing music video"` | **23.9 – 29.5 s** | **1 – 2** (on-demand) | Turn 1 opened YouTube in a new tab (0 screenshots); on-demand Vision inspected the loaded page, searched/clicked thumbnails, and played real relaxing music videos live with audio (`12 Hours of Relaxing Sleep Music... - YouTube`, `Relaxing music Relieves stress... - YouTube`, verified in `qa/screenshots/live_w3_youtube_video.jpg`). When a 3B spatial click missed on a later run, the 3-repeat safety circuit breaker stopped honestly rather than falsely reporting completion. |
| **W4** | `"open notepad and write a short welcome message"` | **6.84 s** | **0** | Launched UWP Notepad (`Microsoft.WindowsNotepad_8wekyb3d8bbwe!App`), settled `RichEditD2DPT` editor focus, typed via atomic clipboard-preserving UTF-16 paste (`Ctrl+V` + original clipboard restore), and verified **100% verbatim** via Windows UI Automation `TextPattern`: `'Welcome to our new application!'` (`qa/screenshots/live_w4_notepad.jpg`). |
| **W5** | Guide Mode + Security + Takeover + Cleanup | **5.3 – 11.9 s** | **1** (Guide) | Guide Mode highlighted target with `0` clicks (`actions=0`); revoking `ComputerControl` blocked execution (`status=failed, actions=0`); high-risk prompt triggered `WaitingConfirmation`; `emergency_stop()` = **`0 ms`**; physical mouse takeover = `paused=true`; clean unload left **`0`** orphan `llama-server.exe` processes. |

## Key Engineering Fixes Validated Empirically
1. **Intent-First + On-Demand Vision Redesign**: Eliminated blind Turn-1 screenshots (cutting simple app/URL tasks from 12–40 s down to **1.5–1.9 s** with **0 screenshots**) while keeping Vision strictly on demand for webpage/UI interaction.
2. **Dynamic Windows StartApps + Registry Default Browser**: Zero hardcoded app or website maps — queries `Get-StartApps` once in background (113 apps discovered) and reads `HKCU\...\UrlAssociations\https\UserChoice` via native `advapi32::RegGetValueW` so `open_url` always opens a brand-new tab in the user's actual default browser.
3. **WinUI3 Notepad Typing Fix (`RichEditD2DPT` / `TSF`)**: Visual inspection + UIA `TextPattern` caught both `enigo` key drops and Windows 11's `KEYEVENTF_UNICODE` (`VK_PACKET`) repeat bug. Replaced Windows typing with spaced atomic clipboard-preserving UTF-16 paste (`25 ms` per keystroke + `240 ms` clipboard restore), achieving **100% verbatim** text in Windows 11 Notepad and Chromium browsers.
4. **Pill Click Shield & Bottom-Right Compact Execution Chip**: Yields keyboard focus automatically when execution begins, auto-docks the pill to a `340×56` corner chip above the taskbar clock, and hides/restores (`SW_SHOWNOACTIVATE`) if any coordinate click lands within `24 px` of the pill.
5. **125% Windows DPI Click Alignment & 28-px Vision Patch Alignment**: `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `896×504` (28-px multiple) captures + `-np 1 -c 4096` + `-ngl 99` (for `<= 3.8 GB` models) keep GPU VRAM lean and clicks pixel-accurate.
