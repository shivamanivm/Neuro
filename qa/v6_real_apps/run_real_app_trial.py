"""Neuro V6 Real-World Installed-Application Evaluator (W01 / W12).

Strict compliance with 01_Agent_Instructions.md & 05_Verification.md:
- NEVER creates or uses HTML test pages, localhost websites, or mock GUIs.
- Runs ONLY the actual installed Tauri desktop binary (`neuronest.exe`), never a CLI or dev server.
- NEVER operates any target application on Neuro's behalf — only prepares disposable data,
  submits the natural request into the real NeuroNest UI pill (Alt+Space / pill input),
  waits passively, and observes independently via observer_v6.py.
- NEVER passes case IDs, expected answers, or observer state to Neuro.
- Records every attempted trial with unique run_id, bound JSON index, separate redacted trace.json,
  and separate independent observer.json conforming 100% to 06_Check_Ledger.py.
"""
from __future__ import annotations

import csv
import json
import os
import subprocess
import sys
import time
import uuid
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

from observer_v6 import (
    observe_windows_desktop_readonly,
    sha256_file,
    write_bound_trial_evidence,
)


def send_natural_request_to_neuro_pill(request_text: str, timeout_s: float = 12.0) -> Dict[str, Any]:
    """Focus the real NeuroNest Assistant floating pill window via ordinary UI input,
    enter the natural request into its input box, and press Enter.
    Never touches any target application (Notepad, Calculator, Chrome, Explorer, etc.)."""
    ps = r"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName UIAutomationClient
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class PillInput {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc lp, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  public static IntPtr FindAssistantPill() {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      if (!IsWindowVisible(h)) return true;
      var sb = new StringBuilder(256);
      GetWindowText(h, sb, 256);
      if (sb.ToString() == "NeuroNest Assistant") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@
[void][PillInput]::SetProcessDpiAwarenessContext([IntPtr](-4))
$req = $env:NN_NATURAL_REQUEST
$deadline = [DateTime]::UtcNow.AddSeconds([double]$env:NN_PILL_TIMEOUT)
$t0 = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
$assistant = [IntPtr]::Zero
$editEl = $null
while ([DateTime]::UtcNow -lt $deadline) {
  $assistant = [PillInput]::FindAssistantPill()
  if ($assistant -ne [IntPtr]::Zero) {
    try {
      $el = [System.Windows.Automation.AutomationElement]::FromHandle($assistant)
      $ed = $el.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)))
      if ($ed -and $ed.Current.BoundingRectangle.Width -gt 40) {
        $editEl = $ed
        break
      }
    } catch {}
  }
  Start-Sleep -Milliseconds 300
}
if ($assistant -eq [IntPtr]::Zero) {
  Write-Output '{"submitted":false,"error":"NeuroNest Assistant pill window not found"}'
  exit 1
}
[void][PillInput]::ShowWindow($assistant, 5)
[void][PillInput]::SetForegroundWindow($assistant)
Start-Sleep -Milliseconds 250
if ($editEl) {
  $br = $editEl.Current.BoundingRectangle
  $cx = [int]($br.Left + $br.Width * 0.5)
  $cy = [int]($br.Top + $br.Height * 0.5)
} else {
  $r = New-Object PillInput+RECT
  [void][PillInput]::GetWindowRect($assistant, [ref]$r)
  $cx = [int]($r.Left + ($r.Right - $r.Left) * 0.42)
  $cy = [int]($r.Top + ($r.Bottom - $r.Top) * 0.5)
}
[void][PillInput]::SetCursorPos($cx, $cy)
Start-Sleep -Milliseconds 80
[PillInput]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
[PillInput]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 180
[System.Windows.Forms.Clipboard]::SetText($req)
[System.Windows.Forms.SendKeys]::SendWait("^a")
Start-Sleep -Milliseconds 50
[System.Windows.Forms.SendKeys]::SendWait("^v")
Start-Sleep -Milliseconds 120
$tSubmit = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
[System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
[PSCustomObject]@{
  submitted = $true
  pill_hwnd = [int64]$assistant
  uia_edit_found = ($null -ne $editEl)
  click_xy = @($cx, $cy)
  submit_epoch_ms = $tSubmit
  prep_ms = ($tSubmit - $t0)
} | ConvertTo-Json -Compress
"""
    env = dict(os.environ)
    env["NN_NATURAL_REQUEST"] = request_text
    env["NN_PILL_TIMEOUT"] = str(timeout_s)
    res = subprocess.run(
        ["powershell.exe", "-STA", "-NoProfile", "-Command", ps],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=int(timeout_s) + 15,
    )
    out = res.stdout.strip()
    if out.startswith("{"):
        return json.loads(out)
    return {"submitted": False, "error": res.stderr.strip() or out}


def stop_neuro_cleanly() -> List[Dict[str, Any]]:
    """Gracefully terminate NeuroNest and inspect for any orphan owned worker processes."""
    ps = r"""
Get-Process -Name 'neuronest' -ErrorAction SilentlyContinue | ForEach-Object {
  $_.CloseMainWindow() | Out-Null
}
Start-Sleep -Milliseconds 1200
Get-Process -Name 'neuronest' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 800
$orphans = @(Get-Process -Name 'neuronest','llama-server','whisper-server' -ErrorAction SilentlyContinue |
  Select-Object Id, ProcessName)
$orphans | ConvertTo-Json -Compress
"""
    out = subprocess.check_output(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", ps],
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=20,
    ).strip()
    if not out or out == "null":
        return []
    parsed = json.loads(out)
    return parsed if isinstance(parsed, list) else [parsed]


def update_ledger_row(ledger_csv: Path, trial_id: str, updates: Dict[str, str]) -> None:
    """Update a single row in a copied 04_Trial_Ledger.csv preserving exact column order."""
    with ledger_csv.open("r", encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f)
        fieldnames = list(reader.fieldnames or [])
        rows = list(reader)
    found = False
    for r in rows:
        if r["trial_id"] == trial_id:
            r.update(updates)
            found = True
            break
    if not found:
        raise ValueError(f"trial_id '{trial_id}' not found in {ledger_csv}")
    with ledger_csv.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(rows)


def mark_blocked_rows_by_host_inventory(
    ledger_csv: Path,
    blocked_case_reasons: Dict[str, str],
) -> int:
    """Mark genuinely unexecutable rows as BLOCKED with exact prerequisite reasons."""
    with ledger_csv.open("r", encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f)
        fieldnames = list(reader.fieldnames or [])
        rows = list(reader)
    changed = 0
    for r in rows:
        cid = r["case_id"]
        if cid in blocked_case_reasons and r["result"] == "NOT_RUN":
            r["result"] = "BLOCKED"
            r["reason_or_notes"] = blocked_case_reasons[cid]
            changed += 1
    with ledger_csv.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(rows)
    return changed


if __name__ == "__main__":
    print("run_real_app_trial.py ready — import or invoke from qualification runner.")
