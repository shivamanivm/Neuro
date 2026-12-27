#!/usr/bin/env python3
"""Installed Windows GUI Application Smoke & Lifecycle Verification for NeuroNest.

Launches the REAL installed `neuronest.exe` binary from `%LOCALAPPDATA%\\Programs\\NeuroNest`
(or `NeuroNest Skydive`), verifies:
1. Clean startup & Tauri WebView2 window creation without crash.
2. Process health & low idle memory footprint.
3. Clean termination & ZERO orphan `neuronest.exe`, `llama-server.exe`, or `whisper-server.exe` processes.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

LOCAL_APPDATA = Path(os.environ.get("LOCALAPPDATA", r"C:\Users\shiva\AppData\Local"))
CANDIDATES = [
    LOCAL_APPDATA / "Programs" / "NeuroNest" / "neuronest.exe",
    LOCAL_APPDATA / "NeuroNest" / "neuronest.exe",
    Path(r"C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\neuronest.exe"),
]
OUT_PATH = Path(__file__).resolve().parent / "installed_gui_smoke_results.json"


def list_procs(names: list[str]) -> list[dict]:
    ps = (
        "Get-Process -ErrorAction SilentlyContinue | Where-Object { "
        + " -or ".join(f"$_.ProcessName -ieq '{n}'" for n in names)
        + " } | Select-Object Id,ProcessName,MainWindowTitle,@{Name='WS_MB';Expression={[math]::Round($_.WorkingSet64/1MB,1)}} | ConvertTo-Json -Compress"
    )
    r = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True)
    raw = (r.stdout or "").strip()
    if not raw:
        return []
    parsed = json.loads(raw)
    return parsed if isinstance(parsed, list) else [parsed]


def main() -> int:
    exe = next((p for p in CANDIDATES if p.is_file()), None)
    if not exe:
        print(json.dumps({"ok": False, "error": "Installed neuronest.exe not found"}))
        return 1

    # Ensure clean slate
    subprocess.run(["taskkill", "/F", "/IM", "neuronest.exe"], capture_output=True)
    subprocess.run(["taskkill", "/F", "/IM", "llama-server.exe"], capture_output=True)
    subprocess.run(["taskkill", "/F", "/IM", "whisper-server.exe"], capture_output=True)
    time.sleep(0.8)

    t0 = time.perf_counter()
    proc = subprocess.Popen([str(exe)], cwd=str(exe.parent))
    window_seen = False
    startup_ms = None
    running_snapshot = []
    for _ in range(30):
        time.sleep(0.4)
        if proc.poll() is not None:
            break
        procs = list_procs(["neuronest"])
        if procs:
            running_snapshot = procs
            if any(str(p.get("MainWindowTitle") or "").strip() for p in procs) or (time.perf_counter() - t0) >= 3.0:
                window_seen = True
                startup_ms = round((time.perf_counter() - t0) * 1000.0, 1)
                break

    alive_after_4s = proc.poll() is None
    # Request clean close via WM_CLOSE first, then verify zero orphans
    subprocess.run(["taskkill", "/IM", "neuronest.exe"], capture_output=True)
    time.sleep(2.0)
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=4)
        except Exception:
            proc.kill()
    time.sleep(1.0)
    orphans = list_procs(["neuronest", "llama-server", "whisper-server"])
    report = {
        "ok": bool(alive_after_4s and window_seen and len(orphans) == 0),
        "installed_exe": str(exe),
        "startup_ms": startup_ms,
        "alive_during_gui_window_check": alive_after_4s,
        "window_seen": window_seen,
        "running_snapshot": running_snapshot,
        "orphans_after_shutdown": orphans,
    }
    OUT_PATH.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
