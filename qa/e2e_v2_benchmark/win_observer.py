#!/usr/bin/env python3
"""Independent read-only Windows desktop & browser observer for Neuro V2 E2E benchmark.

Completely decoupled from Neuro's Rust engine: queries real Windows processes, HWNDs,
monitors, files, and .NET UIAutomationClient directly to verify actual external outcomes.
"""
from __future__ import annotations

import ctypes
import json
import os
import subprocess
import time
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import psutil

user32 = ctypes.windll.user32


def physical_monitor_count() -> int:
    count = ctypes.c_int(0)
    MONITORENUMPROC = ctypes.WINFUNCTYPE(
        ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p
    )

    def _cb(hmon: Any, hdc: Any, lprc: Any, data: Any) -> int:
        count.value += 1
        return 1

    user32.EnumDisplayMonitors(0, 0, MONITORENUMPROC(_cb), 0)
    return int(count.value)


def foreground_window_info() -> Dict[str, Any]:
    hwnd = user32.GetForegroundWindow()
    buf = ctypes.create_unicode_buffer(512)
    user32.GetWindowTextW(hwnd, buf, 512)
    pid = ctypes.c_ulong(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    proc_name = ""
    try:
        if pid.value:
            proc_name = psutil.Process(pid.value).name()
    except Exception:
        pass
    return {"hwnd": int(hwnd), "pid": int(pid.value), "process": proc_name, "title": buf.value}


def list_process_names() -> List[str]:
    names = []
    for p in psutil.process_iter(["name"]):
        try:
            n = p.info.get("name")
            if n:
                names.append(n.lower())
        except Exception:
            continue
    return names


def count_process(image_name: str) -> int:
    target = image_name.lower()
    return sum(1 for n in list_process_names() if n == target)


def close_test_apps(keep_chrome_pid: Optional[int] = None) -> None:
    targets = {"calculatorapp.exe", "notepad.exe"}
    # First send WM_CLOSE gently to Notepad/Calculator windows so Win11 Notepad doesn't crash-restore stale tabs
    WNDENUMPROC = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    WM_CLOSE = 0x0010
    target_pids = set()
    for p in psutil.process_iter(["pid", "name"]):
        try:
            name = (p.info.get("name") or "").lower()
            if name in targets:
                target_pids.add(p.info["pid"])
        except Exception:
            continue
    if target_pids:
        def _close_cb(hwnd: Any, _lp: Any) -> bool:
            pid = ctypes.c_ulong(0)
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if int(pid.value) in target_pids:
                user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
            return True
        user32.EnumWindows(WNDENUMPROC(_close_cb), 0)
        time.sleep(0.35)
    for p in psutil.process_iter(["pid", "name"]):
        try:
            name = (p.info.get("name") or "").lower()
            if name in targets:
                p.kill()
        except Exception:
            continue
    # Clear Windows 11 Notepad persisted unsaved TabState cache between independent test cases
    # so unsaved tabs from a prior case cannot contaminate a subsequent case's starting state.
    if "notepad.exe" in targets:
        try:
            tab_state = (
                Path(os.environ.get("LOCALAPPDATA", ""))
                / "Packages"
                / "Microsoft.WindowsNotepad_8wekyb3d8bbwe"
                / "LocalState"
                / "TabState"
            )
            if tab_state.exists():
                for f in tab_state.glob("*"):
                    try:
                        if f.is_file():
                            f.unlink()
                    except Exception:
                        pass
        except Exception:
            pass
    time.sleep(0.25)


def read_uia_snapshot() -> Dict[str, Any]:
    """Read real Windows Calculator result and Windows Notepad text via independent .NET UIA."""
    ps = r"""
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $res = @{ calculator = $null; notepad_windows = @(); explorer_windows = @() }
    $wins = $root.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($w in $wins) {
        try {
            $name = $w.Current.Name
            $cls = $w.Current.ClassName
            if ($name -match 'Calculator' -or $cls -eq 'ApplicationFrameWindow') {
                $cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::AutomationIdProperty, 'CalculatorResults')
                $el = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
                if ($el -ne $null) { $res.calculator = $el.Current.Name }
            }
            if ($cls -eq 'Notepad' -or ($name -match 'Notepad')) {
                $txt = ''
                $docCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Document)
                $edits = $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, $docCond)
                foreach ($e in $edits) {
                    $pat = $null
                    if ($e.TryGetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern, [ref]$pat)) {
                        $t = $pat.DocumentRange.GetText(-1)
                        if ($t.Length -gt $txt.Length) { $txt = $t }
                    }
                }
                if (-not $txt) {
                    $editCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
                    $e2 = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $editCond)
                    if ($e2 -ne $null) {
                        $pat2 = $null
                        if ($e2.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$pat2)) { $txt = $pat2.Current.Value }
                    }
                }
                $res.notepad_windows += @{ title = $name; text = $txt }
            }
            if ($cls -eq 'CabinetWClass') {
                $items = @()
                $liCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::ListItem)
                $lis = $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, $liCond)
                foreach ($li in $lis) {
                    try {
                        $r = $li.Current.BoundingRectangle
                        if ($li.Current.Name -and $r.Height -gt 0) {
                            $items += @{ name = $li.Current.Name; y = [int]$r.Top }
                        }
                    } catch {}
                }
                $ordered = ($items | Sort-Object { $_.y } | ForEach-Object { $_.name })
                $res.explorer_windows += @{ title = $name; items = @($ordered) }
            }
        } catch {}
    }
    $res | ConvertTo-Json -Depth 5 -Compress
    """
    try:
        out = subprocess.check_output(
            ["powershell", "-NoProfile", "-Command", ps],
            stderr=subprocess.DEVNULL,
            timeout=10,
        ).decode("utf-8", errors="replace").strip()
        if out:
            return json.loads(out)
    except Exception as e:
        return {"error": str(e), "calculator": None, "notepad_windows": [], "explorer_windows": []}
    return {"calculator": None, "notepad_windows": [], "explorer_windows": []}


def bring_hwnd_to_front(h: int) -> None:
    """Reliably foreground a specific test window HWND on Windows 11 despite Foreground Lock."""
    fg = user32.GetForegroundWindow()
    cur_tid = ctypes.windll.kernel32.GetCurrentThreadId()
    fg_tid = user32.GetWindowThreadProcessId(fg, None) if fg else 0
    tgt_tid = user32.GetWindowThreadProcessId(h, None)
    if fg_tid and fg_tid != cur_tid:
        user32.AttachThreadInput(fg_tid, cur_tid, True)
    if tgt_tid and tgt_tid != cur_tid:
        user32.AttachThreadInput(tgt_tid, cur_tid, True)
    try:
        user32.ShowWindow(h, 9)  # SW_RESTORE
        SWP_NOMOVE_NOSIZE = 0x0001 | 0x0002 | 0x0040
        user32.SetWindowPos(h, ctypes.c_void_p(-1), 0, 0, 0, 0, SWP_NOMOVE_NOSIZE)
        user32.SetWindowPos(h, ctypes.c_void_p(-2), 0, 0, 0, 0, SWP_NOMOVE_NOSIZE)
        user32.BringWindowToTop(h)
        user32.SetForegroundWindow(h)
    finally:
        if fg_tid and fg_tid != cur_tid:
            user32.AttachThreadInput(fg_tid, cur_tid, False)
        if tgt_tid and tgt_tid != cur_tid:
            user32.AttachThreadInput(tgt_tid, cur_tid, False)
    time.sleep(0.25)


def open_notepad_with_file(path: Path) -> subprocess.Popen:
    proc = subprocess.Popen(["notepad.exe", str(path)])
    time.sleep(1.0)
    # Foreground the newly opened Notepad window cleanly
    WNDENUMPROC = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    found: List[int] = []
    def _cb(hwnd: Any, _lp: Any) -> bool:
        if not user32.IsWindowVisible(hwnd):
            return True
        buf = ctypes.create_unicode_buffer(256)
        user32.GetWindowTextW(hwnd, buf, 256)
        if "notepad" in buf.value.lower() or path.name.lower() in buf.value.lower():
            found.append(int(hwnd))
        return True
    user32.EnumWindows(WNDENUMPROC(_cb), 0)
    if found:
        bring_hwnd_to_front(found[0])
    return proc


def move_physical_mouse_burst() -> None:
    """Physically move cursor > 120 px for genuine UX-01 physical mouse takeover testing."""
    for x, y in [(260, 260), (480, 320), (680, 410)]:
        user32.SetCursorPos(x, y)
        time.sleep(0.08)


class IsolatedChromeCdp:
    def __init__(self, port: int, profile_dir: Path) -> None:
        self.port = port
        self.profile_dir = profile_dir
        self.proc: Optional[subprocess.Popen] = None

    def start(self, initial_url: str = "about:blank") -> None:
        chrome = Path(r"C:\Program Files\Google\Chrome\Application\chrome.exe")
        if not chrome.is_file():
            raise RuntimeError(f"Chrome not found at {chrome}")
        self.profile_dir.mkdir(parents=True, exist_ok=True)
        args = [
            str(chrome),
            f"--remote-debugging-port={self.port}",
            f"--user-data-dir={self.profile_dir}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-popup-blocking",
            "--window-size=1280,820",
            "--window-position=80,40",
            initial_url,
        ]
        self.proc = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 12.0
        while time.time() < deadline:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json/version", timeout=1.0) as r:
                    if r.status == 200:
                        return
            except Exception:
                time.sleep(0.25)
        raise RuntimeError(f"Chrome CDP on port {self.port} failed to become ready")

    def navigate(self, url: str) -> None:
        """Open URL in a clean tab and close extra stale test tabs via CDP HTTP endpoints."""
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json/list", timeout=2.0) as r:
                tabs = json.loads(r.read().decode("utf-8"))
        except Exception:
            tabs = []
        # Create new tab via PUT /json/new?<url>
        req = urllib.request.Request(f"http://127.0.0.1:{self.port}/json/new?{url}", method="PUT")
        try:
            with urllib.request.urlopen(req, timeout=3.0) as r:
                new_tab = json.loads(r.read().decode("utf-8"))
                new_id = new_tab.get("id")
        except Exception:
            new_id = None
        for t in tabs:
            if t.get("type") == "page" and t.get("id") != new_id:
                try:
                    urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json/close/{t['id']}", timeout=1.5)
                except Exception:
                    pass
        if new_id:
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json/activate/{new_id}", timeout=1.5)
            except Exception:
                pass
        time.sleep(0.45)
        # Bring Chrome window to foreground cleanly
        if self.proc:
            self.focus_chrome()

    def focus_chrome(self) -> None:
        """Focus strictly the isolated test Chrome window belonging to self.proc (NEVER the user's personal Chrome!)."""
        if not self.proc:
            return
        try:
            parent = psutil.Process(self.proc.pid)
            pids = {parent.pid} | {c.pid for c in parent.children(recursive=True)}
        except Exception:
            pids = {self.proc.pid}
        found_hwnds: List[int] = []
        WNDENUMPROC = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)

        def _enum_cb(hwnd: Any, _lp: Any) -> bool:
            if not user32.IsWindowVisible(hwnd):
                return True
            pid = ctypes.c_ulong(0)
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if int(pid.value) in pids:
                length = user32.GetWindowTextLengthW(hwnd)
                if length > 0:
                    found_hwnds.append(int(hwnd))
            return True

        user32.EnumWindows(WNDENUMPROC(_enum_cb), 0)
        for h in found_hwnds[:1]:
            # Bypass Windows 11 Foreground Lock reliably via AttachThreadInput + Alt tap + TOPMOST pulse
            fg = user32.GetForegroundWindow()
            cur_tid = ctypes.windll.kernel32.GetCurrentThreadId()
            fg_tid = user32.GetWindowThreadProcessId(fg, None) if fg else 0
            tgt_tid = user32.GetWindowThreadProcessId(h, None)
            if fg_tid and fg_tid != cur_tid:
                user32.AttachThreadInput(fg_tid, cur_tid, True)
            if tgt_tid and tgt_tid != cur_tid:
                user32.AttachThreadInput(tgt_tid, cur_tid, True)
            try:
                user32.ShowWindow(h, 9)  # SW_RESTORE
                # Pulse HWND_TOPMOST (-1) then HWND_NOTOPMOST (-2) so window rises above Antigravity/IDE
                SWP_NOMOVE_NOSIZE = 0x0001 | 0x0002 | 0x0040
                user32.SetWindowPos(h, ctypes.c_void_p(-1), 0, 0, 0, 0, SWP_NOMOVE_NOSIZE)
                user32.SetWindowPos(h, ctypes.c_void_p(-2), 0, 0, 0, 0, SWP_NOMOVE_NOSIZE)
                user32.BringWindowToTop(h)
                user32.SetForegroundWindow(h)
            finally:
                if fg_tid and fg_tid != cur_tid:
                    user32.AttachThreadInput(fg_tid, cur_tid, False)
                if tgt_tid and tgt_tid != cur_tid:
                    user32.AttachThreadInput(tgt_tid, cur_tid, False)
            time.sleep(0.25)

    def is_running(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def stop(self) -> None:
        if self.proc and self.proc.poll() is None:
            try:
                parent = psutil.Process(self.proc.pid)
                for c in parent.children(recursive=True):
                    try:
                        c.kill()
                    except Exception:
                        pass
                parent.kill()
            except Exception:
                pass
        self.proc = None
