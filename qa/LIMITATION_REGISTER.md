# Limitation Register

| ID | Limitation | Subsystem | Root Cause | Solution / Mitigation | Status |
| --- | --- | --- | --- | --- | --- |
| LIM-01 | Windows installers are unsigned | Packaging | No Authenticode signing cert available locally | Documented in `BUILD.md`, `STATUS.md`, `RELEASE_READINESS.md`; users verify locally | Accepted limitation |
| LIM-02 | `llama-server` & `whisper-server` not bundled in 4.5 MiB installer | Local AI / Voice | Keeping installer lightweight (< 7 MiB) and GPU-backend flexible | Auto-detects `llama-server` on PATH or loopback Ollama/LM Studio (`127.0.0.1`); Level 0 works with zero AI model | Mitigated |
| LIM-03 | Linux & macOS native runtime unverified | Cross-platform | Audit executed on Windows 11 host only | Cross-platform DeskDive + `computer-use` interfaces retained; marked `Not tested` in matrix | Pending native hosts |
| LIM-04 | Shared Windows Edge WebView2 memory | Performance | Tauri v2 uses system WebView2 for rendering | Rust core kept at ~36–38 MB RAM; WebView2 memory disclosed transparently | Hardware/OS inherent |
| LIM-05 | Elevated (Administrator) Windows apps block non-elevated input/hooks | OS Security | Windows UIPI boundary | Respected strictly — never bypassed | OS security boundary |
