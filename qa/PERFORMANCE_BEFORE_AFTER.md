# Performance Before & After Optimization

| Metric | Before Audit (v0.1.0 baseline) | After Repair (`qa/audit-repair-v0.1`) | Delta / Notes |
| --- | --- | --- | --- |
| Battery query (`tell the battery percentage`) | **1,668 ms** (PowerShell CIM spawn) | **< 1 ms** (Win32 `GetSystemPowerStatus`) | **>1,600× faster**, zero child process |
| 120× repeated Level 0 + SQLite stress batch | Not measured | **0.34 s total** (~2.8 ms/iteration, p95 < 100 ms) | Verified zero leaks, 120/120 pass |
| 100-case Task Router benchmark | 99/100 (BUG-011 false positive) | **100/100** (~13 µs median route latency) | Deterministic, zero AI model loaded |
| Global double-Escape monitor idle CPU | N/A (not wired) | **~0% idle** (250 ms idle sleep when no active task; 25 ms polling only while running) | < 50 ms stop latency while active |
| PCM microphone buffer ceiling | Unbounded `Vec<i16>` | Capped at **120 s** (~3.8 MB max @ 16 kHz) | Prevents runaway RAM leak |
| Rust host process WorkingSet RAM | **35.66 – 37.69 MB** | Re-measured after rebuild | Well under 150 MB Rust core target |
| Shared Windows Edge WebView2 processes | **535.5 MB** (host-wide shared across all WebView2 apps) | Disclosed transparently | Inherent to Windows WebView2 runtime |
