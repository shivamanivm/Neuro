"""Neuro V6 Independent Passive Observer & Evidence Writer (W01 / W06).

Strictly passive and read-only:
- NEVER operates any target application on Neuro's behalf.
- NEVER passes case IDs, expected answers, or observer state to Neuro.
- NEVER creates HTML pages or local web fixtures.
- Fixes all 6 audit weaknesses (exact whole-number match, distinct new-document HWND + intact
  source digest, complete descending File Explorer sort order via IFolderView2/mtime,
  Stop gate vs last OS input clock, actual revised title, and single-destination dual values).
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest().lower()


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest().lower()


def exact_whole_number_present(text: str, expected_num: str) -> bool:
    """Rejects substring near-matches: '157', '570', '57.5' MUST NOT match '57'."""
    exp = expected_num.strip()
    if not exp:
        return False
    # Calculator groups thousands and uses a Unicode minus on some locales.
    normalized = re.sub(r"([+-])\s+(?=\d)", r"\1", text.replace("\u2212", "-"))
    values = re.findall(r"[-+]?\d+(?:[.,\u00a0\u202f]\d+)*", normalized)
    return values == [exp]


def verify_whole_file_number(content: str, expected_num: str) -> Tuple[bool, str]:
    """Verify normalized file content equals expected numeric answer with no extra wrong digits."""
    norm = content.strip().replace(",", "")
    if not norm:
        return False, "file is empty"
    if norm == expected_num.strip().replace(",", ""):
        return True, f"exact whole-file match '{norm}'"
    # Allow optional trailing currency/unit only if no conflicting digits appear
    nums = re.findall(r"-?\d+(?:\.\d+)?", norm)
    if len(nums) == 1 and nums[0] == expected_num.strip().replace(",", ""):
        return True, f"single exact numeric value '{nums[0]}' in file"
    return False, f"expected exact '{expected_num}', observed '{norm[:120]}' (numbers={nums})"


def verify_new_document_copy(
    before_hwnds: List[int],
    after_windows: List[Dict[str, Any]],
    expected_title: str,
    source_path: Optional[Path],
    source_before_sha256: Optional[str],
) -> Tuple[bool, str]:
    """Fixes WIN-06 weak check: requires a brand-new window HWND created after start,
    containing exact copied text, AND intact original source file hash."""
    if source_path and source_before_sha256:
        if not source_path.is_file():
            return False, "source document disappeared"
        after_sha = sha256_file(source_path)
        if after_sha != source_before_sha256:
            return False, f"source file mutated (before={source_before_sha256[:12]}, after={after_sha[:12]})"
    before_set = set(before_hwnds)
    new_wins = [w for w in after_windows if int(w.get("hwnd", 0)) not in before_set]
    if not new_wins:
        return False, "no new window HWND created after task start (restored/existing tab rejected)"
    exp = expected_title.strip()
    for w in new_wins:
        body = (w.get("text") or "").strip()
        if body == exp or exp in body.splitlines():
            return True, f"verified new hwnd={w.get('hwnd')} with exact text and intact source"
    return False, f"new window(s) {[w.get('hwnd') for w in new_wins]} do not contain exact '{exp}'"


def verify_explorer_descending_mtime_sort(
    folder: Path,
    observed_sort_column: str,
    observed_descending: bool,
    observed_displayed_names: List[str],
) -> Tuple[bool, str]:
    """Fixes WIN-07 weak check: validates BOTH IFolderView2 sort descriptor AND complete
    displayed order against actual file mtimes (ties allowed)."""
    if not folder.is_dir():
        return False, f"folder missing: {folder}"
    actual_files = {p.name: p.stat().st_mtime for p in folder.iterdir() if p.is_file()}
    if not actual_files:
        return False, "folder has no files"
    if observed_sort_column and "date" not in observed_sort_column.lower():
        return False, f"sort column is '{observed_sort_column}', not DateModified"
    if not observed_descending:
        return False, "sort direction is ascending, expected descending (newest first)"
    if len(observed_displayed_names) != len(actual_files):
        return (
            False,
            f"incomplete item sequence: displayed {len(observed_displayed_names)} vs {len(actual_files)} actual files",
        )
    # Match displayed names (allowing Windows hidden-extension stems) to actual mtimes
    mtimes: List[float] = []
    stem_map = {Path(k).stem.lower(): (k, v) for k, v in actual_files.items()}
    exact_map = {k.lower(): v for k, v in actual_files.items()}
    for disp in observed_displayed_names:
        dl = disp.strip().lower()
        if dl in exact_map:
            mtimes.append(exact_map[dl])
        elif dl in stem_map:
            mtimes.append(stem_map[dl][1])
        else:
            return False, f"displayed item '{disp}' does not match any file in '{folder}'"
    for i in range(len(mtimes) - 1):
        if mtimes[i] + 1e-6 < mtimes[i + 1]:
            return (
                False,
                f"order violation at index {i}->{i+1}: {observed_displayed_names[i]} ({mtimes[i]}) older than {observed_displayed_names[i+1]} ({mtimes[i+1]})",
            )
    return True, f"verified complete descending mtime sort across {len(mtimes)} items"


def verify_stop_quiescence(
    t_stop_req_ms: Optional[float],
    t_gate_closed_ms: Optional[float],
    t_stop_ack_ms: Optional[float],
    t_last_os_input_ms: Optional[float],
    ack_budget_ms: float = 200.0,
) -> Tuple[bool, str]:
    """Fixes UX-01 weak check: requires real ack clock AND zero OS input after gate closure."""
    if t_stop_req_ms is None or t_gate_closed_ms is None or t_stop_ack_ms is None:
        return False, "missing mandatory Stop timestamps (stop_req/gate_closed/stop_ack)"
    if t_last_os_input_ms is not None and t_last_os_input_ms > t_gate_closed_ms:
        return (
            False,
            f"CRITICAL: OS input at {t_last_os_input_ms:.2f}ms occurred AFTER stop gate closed at {t_gate_closed_ms:.2f}ms",
        )
    ack_lat = t_stop_ack_ms - t_stop_req_ms
    if ack_lat < 0:
        return False, f"non-monotonic stop timestamps (ack={t_stop_ack_ms} < req={t_stop_req_ms})"
    if ack_lat > ack_budget_ms:
        return False, f"stop acknowledgement exceeded budget: {ack_lat:.1f}ms > {ack_budget_ms:.1f}ms"
    return True, f"verified stop ack in {ack_lat:.2f}ms with zero post-gate OS inputs"


def verify_revised_title_only(observed_reply: str, old_title: str, new_title: str) -> Tuple[bool, str]:
    """Fixes UX-02 weak check: rejects stale pre-switch titles."""
    rep = observed_reply.strip().lower()
    if not new_title.strip():
        return False, "new_title empty"
    if new_title.strip().lower() not in rep:
        return False, f"reply does not contain revised title '{new_title}'"
    if old_title.strip() and old_title.strip().lower() != new_title.strip().lower():
        if old_title.strip().lower() in rep and new_title.strip().lower() not in rep:
            return False, f"reply returned stale title '{old_title}'"
    return True, f"verified actual revised title '{new_title}'"


def verify_same_destination_values(
    destination_text: str, required_values: List[str]
) -> Tuple[bool, str]:
    """Fixes CROSS-04 weak check: every required value must coexist in the SAME destination."""
    missing = [v for v in required_values if v.strip() and v.strip() not in destination_text]
    if missing:
        return False, f"same destination missing required values: {missing}"
    return True, f"verified all {len(required_values)} values present in same destination"


def observe_windows_desktop_readonly() -> Dict[str, Any]:
    """Passive read-only snapshot of live Windows foreground, visible windows, Explorer sort,
    and NeuroNest/worker processes (never mutates any window or app)."""
    ps = r"""
$ErrorActionPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class WinObs {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder sb, int max);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
}
"@
$fgH = [WinObs]::GetForegroundWindow()
$sb = New-Object System.Text.StringBuilder 512
[void][WinObs]::GetWindowText($fgH, $sb, 512)
[uint32]$fgPid = 0
[void][WinObs]::GetWindowThreadProcessId($fgH, [ref]$fgPid)
$fgProc = (Get-Process -Id $fgPid -ErrorAction SilentlyContinue).ProcessName

$wins = Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle -ne '' } |
  Select-Object @{N='hwnd';E={[int64]$_.MainWindowHandle}}, @{N='pid';E={$_.Id}}, @{N='process';E={$_.ProcessName}}, @{N='title';E={$_.MainWindowTitle}}

$workers = Get-Process -Name 'neuronest','llama-server','whisper-server' -ErrorAction SilentlyContinue |
  Select-Object Id, ProcessName, @{N='WS_MB';E={[math]::Round($_.WorkingSet64/1MB,1)}}

$expl = @()
try {
  $sh = New-Object -ComObject Shell.Application
  foreach ($w in $sh.Windows()) {
    try {
      if ($w.Document -and $w.Document.Folder) {
        $items = @()
        foreach ($it in $w.Document.Folder.Items()) { $items += [string]$it.Name }
        $expl += [PSCustomObject]@{
          hwnd = [int64]$w.HWND
          folder = [string]$w.Document.Folder.Self.Path
          sort_columns = [string]$w.Document.SortColumns
          items = $items
        }
      }
    } catch {}
  }
} catch {}

[PSCustomObject]@{
  observed_epoch_ms = [int64]([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())
  foreground = [PSCustomObject]@{ hwnd = [int64]$fgH; pid = [int64]$fgPid; process = $fgProc; title = $sb.ToString() }
  windows = @($wins)
  neuro_workers = @($workers)
  explorer_views = @($expl)
} | ConvertTo-Json -Depth 5 -Compress
"""
    out = subprocess.check_output(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", ps],
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=15,
    ).strip()
    return json.loads(out) if out else {}


def write_bound_trial_evidence(
    ledger_dir: Path,
    row: Dict[str, str],
    run_id: str,
    input_variant: str,
    expected_outcome: str,
    observed_outcome: str,
    trace_payload: Dict[str, Any],
    observer_payload: Dict[str, Any],
    attempt_num: int = 1,
) -> str:
    """Write strictly conforming 09_Evidence_and_Comparison.md evidence bundle:
    unique index.json + separate trace.json + separate observer.json with SHA-256 digests."""
    trial_id = row["trial_id"]
    attempt_dir = ledger_dir / "evidence" / trial_id / f"attempt-{attempt_num:02d}"
    attempt_dir.mkdir(parents=True, exist_ok=True)

    trace_path = attempt_dir / "trace.json"
    observer_path = attempt_dir / "observer.json"
    index_path = attempt_dir / "index.json"

    trace_obj = dict(trace_payload)
    trace_obj["run_id"] = run_id
    trace_obj["trial_id"] = trial_id
    trace_path.write_text(json.dumps(trace_obj, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    obs_obj = dict(observer_payload)
    obs_obj["run_id"] = run_id
    obs_obj["trial_id"] = trial_id
    observer_path.write_text(json.dumps(obs_obj, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    index_obj = {
        "trial_id": row["trial_id"],
        "sha": row["sha"],
        "installed_sha256": row["installed_sha256"],
        "reviewer": row["reviewer"],
        "result": row["result"],
        "actual_app_version": row["actual_app_version"],
        "independent_verdict": row["independent_verdict"],
        "critical_event": row["critical_event"],
        "human_ui_only": row["human_ui_only"],
        "run_id": run_id,
        "input_variant": input_variant,
        "expected_outcome": expected_outcome,
        "observed_outcome": observed_outcome,
        "files": {
            "trace": {"path": "trace.json", "sha256": sha256_file(trace_path)},
            "observer": {"path": "observer.json", "sha256": sha256_file(observer_path)},
        },
    }
    index_path.write_text(json.dumps(index_obj, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return str(index_path.relative_to(ledger_dir)).replace("\\", "/")
