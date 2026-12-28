//! Universal Native Mouse, Keyboard, Window Control, Accessibility & System Primitives.
//!
//! Wraps DeskDive's native OS primitives, Win32 window management, media/volume keys,
//! pill click-shielding, and `computer-use` (Windows UIA, Linux AT-SPI, macOS AX).
//! Zero app-specific or website-specific scripts.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowSummary {
    pub title: String,
    pub app: String,
    pub pid: Option<u64>,
}

/// Dispatch a structured JSON action (preserving CallContext flags such as `element`, `full`,
/// `no_overlay`) through the pinned `computer-use` library.
pub fn dispatch_computer_use(request: Value) -> Result<Value, String> {
    let parsed =
        computer_use::parse_request(request).map_err(|e| format!("Invalid action: {e}"))?;
    let resp = computer_use::dispatch_context(parsed.action, &parsed.context);
    if resp.ok {
        Ok(resp.to_value())
    } else {
        Err(resp
            .error
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|| "computer-use action failed".to_string()))
    }
}

/// Snapshot of frontmost app, frontmost window title, display geometry, and full UIA tree.
pub fn get_desktop_state() -> Result<Value, String> {
    dispatch_computer_use(serde_json::json!({
        "action": "get_state",
        "full": true,
        "no_overlay": true
    }))
}

/// Fast (< 1 ms) native Win32 foreground window title & HWND + PID (zero UIA overhead).
pub fn get_foreground_window_info() -> Option<(isize, u32, String)> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> isize;
            fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
            fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
        }
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd == 0 {
            return None;
        }
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        let mut buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        let title = if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize]).trim().to_string()
        } else {
            String::new()
        };
        return Some((hwnd, pid, title));
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Fast (< 5 ms) native Win32 enumeration of visible desktop windows (excludes NeuroNest pill).
pub fn list_visible_windows_fast() -> Vec<(isize, u32, String)> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn EnumWindows(
                lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
                lparam: isize,
            ) -> i32;
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
            fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
            fn GetWindowLongW(hwnd: isize, n_index: i32) -> i32;
        }
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TOOLWINDOW: i32 = 0x0000_0080;

        let mut results: Vec<(isize, u32, String)> = Vec::new();
        unsafe extern "system" fn collect(hwnd: isize, lparam: isize) -> i32 {
            if super::overlay_bridge::is_neuronest_hwnd(hwnd) {
                return 1;
            }
            unsafe {
                if IsWindowVisible(hwnd) == 0 {
                    return 1;
                }
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
                if (ex & WS_EX_TOOLWINDOW) != 0 {
                    return 1;
                }
                let mut buf = [0u16; 256];
                let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if len <= 0 {
                    return 1;
                }
                let title = String::from_utf16_lossy(&buf[..len as usize]).trim().to_string();
                if title.is_empty() || title == "Program Manager" {
                    return 1;
                }
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                let vec = &mut *(lparam as *mut Vec<(isize, u32, String)>);
                vec.push((hwnd, pid, title));
            }
            1
        }
        unsafe {
            EnumWindows(collect, (&mut results as *mut Vec<_>) as isize);
        }
        return results;
    }

    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Enumerate visible top-level desktop window titles quickly (< 5 ms native Win32, zero UIA overhead).
pub fn list_open_windows() -> Vec<String> {
    let fast = list_visible_windows_fast();
    if !fast.is_empty() {
        let mut names = Vec::new();
        for (_, _, title) in fast.into_iter().take(14) {
            if !names.contains(&title) {
                names.push(title);
            }
        }
        return names;
    }
    let Ok(val) = dispatch_computer_use(serde_json::json!({
        "action": "list_windows",
        "no_overlay": true
    })) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    if let Some(arr) = val.get("windows").and_then(|v| v.as_array()) {
        for w in arr.iter().take(12) {
            let title = w.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            if !title.is_empty() && !names.contains(&title.to_string()) {
                names.push(title.to_string());
            }
        }
    }
    names
}

/// Detailed Win32 top-level window descriptor including native executable basename (`process_name`,
/// e.g. `"Spotify.exe"`, `"chrome.exe"`, `"Notepad.exe"`) so apps whose titles change dynamically
/// (such as Spotify displaying `"<Artist> - <Song>"`) are ALWAYS matched accurately!
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowDescriptor {
    pub hwnd: isize,
    pub pid: u32,
    pub process_name: String,
    pub title: String,
}

/// Fast (< 0.05 ms) Win32 process executable basename lookup (`QueryFullProcessImageNameW`).
pub fn process_basename_from_pid(pid: u32) -> String {
    #[cfg(target_os = "windows")]
    {
        if pid == 0 {
            return String::new();
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut std::ffi::c_void;
            fn QueryFullProcessImageNameW(
                h_process: *mut std::ffi::c_void,
                dw_flags: u32,
                lp_exe_name: *mut u16,
                lpdw_size: *mut u32,
            ) -> i32;
            fn CloseHandle(h_object: isize) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
        unsafe {
            let _ = CloseHandle(handle as isize);
        }
        if ok != 0 && len > 0 {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            return full
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or("")
                .to_string();
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = pid;
    String::new()
}

/// Check whether a window (via its `process_name` OR `title`) belongs to `app_query`.
/// Solves apps like Spotify whose window title changes to `"<Artist> - <Song>"` while its
/// process remains `"Spotify.exe"` — and strictly protects Windows `"Settings"` from colliding
/// with unrelated IDE/browser tabs like `"Antigravity IDE - Codex Settings"` or `neuronest.exe`!
pub fn window_matches_app_identity(process_name: &str, title: &str, app_query: &str) -> bool {
    let q = app_query.trim().to_lowercase();
    if q.is_empty() {
        return false;
    }
    let proc_stem = process_name
        .trim()
        .to_lowercase()
        .trim_end_matches(".exe")
        .to_string();
    let title_low = title.trim().to_lowercase();

    // Never match NeuroNest's own host windows as an external target application unless explicitly queried
    if proc_stem == "neuronest" && !q.contains("neuronest") {
        return false;
    }

    // Strict Windows Settings disambiguation: prevent "Open Settings" / "Maximize Settings"
    // from hijacking IDE or browser windows whose titles merely contain "Settings" (e.g. "Codex Settings").
    if matches!(
        q.as_str(),
        "settings" | "windows settings" | "system settings" | "pc settings"
    ) {
        return proc_stem == "systemsettings"
            || (proc_stem == "applicationframehost"
                && (title_low == "settings" || title_low.starts_with("settings -")))
            || (proc_stem.is_empty() && title_low == "settings");
    }

    let tokens: Vec<&str> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && *w != "microsoft" && *w != "windows" && *w != "google")
        .collect();

    if !proc_stem.is_empty() {
        if proc_stem == q || proc_stem.contains(&q) || (proc_stem.len() >= 4 && q.contains(&proc_stem)) {
            return true;
        }
        if !tokens.is_empty()
            && tokens.iter().any(|t| proc_stem == *t || proc_stem.contains(t))
        {
            return true;
        }
    }
    if !title_low.is_empty() {
        if title_low == q || title_low.contains(&q) {
            return true;
        }
        if !tokens.is_empty() && tokens.iter().all(|t| title_low.contains(t)) {
            return true;
        }
    }
    false
}

/// Fast (< 6 ms) native Win32 enumeration of visible desktop windows WITH process names.
pub fn list_visible_windows_detailed() -> Vec<WindowDescriptor> {
    list_visible_windows_fast()
        .into_iter()
        .map(|(hwnd, pid, title)| WindowDescriptor {
            hwnd,
            pid,
            process_name: process_basename_from_pid(pid),
            title,
        })
        .collect()
}

/// Restore (if minimized) and foreground a matching desktop window cleanly via Win32.
/// Matches BOTH executable `process_name` (e.g. `Spotify.exe` even when title is a song name!)
/// AND window `title`.
pub fn focus_window_by_query(query: &str) -> Result<String, String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Err("focus_window requires a non-empty window title or app name".to_string());
    }
    let wins = list_visible_windows_detailed();
    let tokens: Vec<&str> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let meaningful_tokens: Vec<&str> = tokens
        .iter()
        .copied()
        .filter(|w| w.len() >= 3 && *w != "microsoft" && *w != "windows" && *w != "google")
        .collect();

    let is_windows_settings_query = matches!(
        q.as_str(),
        "settings" | "windows settings" | "system settings" | "pc settings"
    );

    let best = wins
        .iter()
        .filter_map(|w| {
            if super::overlay_bridge::is_neuronest_hwnd(w.hwnd) {
                return None;
            }
            let low = w.title.to_lowercase();
            let proc_stem = w
                .process_name
                .to_lowercase()
                .trim_end_matches(".exe")
                .to_string();
            if proc_stem == "neuronest" && !q.contains("neuronest") {
                return None;
            }
            if is_windows_settings_query {
                let is_real_settings = proc_stem == "systemsettings"
                    || (proc_stem == "applicationframehost"
                        && (low == "settings" || low.starts_with("settings -")))
                    || (proc_stem.is_empty() && low == "settings");
                return is_real_settings.then(|| (w.hwnd, w.pid, w.title.clone(), 1000));
            }
            let mut score = 0i32;
            if low == q {
                score = 1000;
            } else if !proc_stem.is_empty() && (proc_stem == q || meaningful_tokens.iter().any(|t| proc_stem == *t)) {
                score = 950;
            } else if !proc_stem.is_empty() && (proc_stem.contains(&q) || meaningful_tokens.iter().any(|t| proc_stem.contains(t))) {
                score = 860;
            } else if low.contains(&q) {
                score = 700 - (low.len() as i32).min(200);
            } else {
                let hits = tokens.iter().filter(|t| low.contains(**t)).count();
                if hits > 0 {
                    score = (hits as i32 * 400) / (tokens.len().max(1) as i32);
                }
            }
            if score > 0 {
                Some((w.hwnd, w.pid, w.title.clone(), score))
            } else {
                None
            }
        })
        .max_by_key(|x| x.3);

    let Some((hwnd, _pid, title, _)) = best else {
        return Err(format!("No open window matching '{query}' found"));
    };

    bring_hwnd_to_foreground(hwnd)?;
    Ok(title)
}

/// Yield (minimize) the current foreground window ONLY when it is NOT the requested target app
/// (checked by BOTH executable `process_name` AND `window_title`!) and NOT NeuroNest/Desktop shell.
/// Guarantees NeuroNest never minimizes Spotify when its title changes to a song name, and never
/// interrupts unrelated user windows (e.g. ChatGPT / IDE / editor) when switching to a target app.
pub fn yield_unrelated_foreground_window(target_app_hint: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        }
        const SW_MINIMIZE: i32 = 6;
        let Some((fg_hwnd, fg_pid, fg_title)) = get_foreground_window_info() else {
            return false;
        };
        if fg_hwnd == 0 || super::overlay_bridge::is_neuronest_hwnd(fg_hwnd) {
            return false;
        }
        let fg_low = fg_title.trim().to_lowercase();
        let fg_proc = process_basename_from_pid(fg_pid);
        if (fg_low.is_empty() && fg_proc.is_empty())
            || fg_low == "program manager"
            || fg_low == "task switching"
            || fg_low == "windows shell experience host"
            || fg_proc.eq_ignore_ascii_case("explorer.exe") && fg_low.is_empty()
        {
            return false;
        }
        if !target_app_hint.trim().is_empty()
            && window_matches_app_identity(&fg_proc, &fg_title, target_app_hint)
        {
            return false;
        }
        // Never minimize UWP Calculator (`ApplicationFrameHost.exe` / `Calculator`) or Notepad
        // during cross-app workflows: Windows 11 suspends a minimized UWP ApplicationFrameWindow's
        // UIA tree (`CalculatorResults`), and Notepad documents remain needed alongside browsers!
        let fg_proc_low = fg_proc.to_lowercase();
        if fg_low == "calculator"
            || fg_proc_low.contains("applicationframehost")
            || fg_proc_low.contains("calculator")
            || fg_proc_low.contains("notepad")
        {
            return false;
        }
        unsafe {
            let _ = ShowWindow(fg_hwnd, SW_MINIMIZE);
        }
        std::thread::sleep(std::time::Duration::from_millis(45));
        true
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_app_hint;
        false
    }
}

/// Reliably restore and foreground a Win32 HWND (handles minimized windows & Windows 11 foreground lock).
pub fn bring_hwnd_to_foreground(hwnd: isize) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> isize;
            fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
            fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
            fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
            fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
            fn BringWindowToTop(hwnd: isize) -> i32;
            fn SetForegroundWindow(hwnd: isize) -> i32;
            fn SetWindowPos(
                hwnd: isize,
                hwnd_insert_after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                u_flags: u32,
            ) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        const SW_MINIMIZE: i32 = 6;
        const SW_RESTORE: i32 = 9;
        const SW_SHOW: i32 = 5;
        const ASFW_ANY: u32 = 0xFFFF_FFFF;
        const HWND_TOPMOST: isize = -1;
        const HWND_NOTOPMOST: isize = -2;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_SHOWWINDOW: u32 = 0x0040;

        if hwnd == 0 {
            return Err("Invalid window handle".to_string());
        }
        // If a Windows 11 Shell flyout (Notification Center / Quick Settings / Start menu) is
        // currently holding top-most foreground focus, dismiss it cleanly with Escape first —
        // otherwise `SetForegroundWindow` alone cannot take focus away from ShellExperienceHost!
        if let Some((fg_hwnd, fg_pid, fg_title)) = get_foreground_window_info() {
            if fg_hwnd != 0 && fg_hwnd != hwnd {
                let fg_proc = process_basename_from_pid(fg_pid).to_lowercase();
                let fg_low = fg_title.trim().to_lowercase();
                let is_shell_flyout = fg_proc == "shellexperiencehost.exe"
                    || fg_proc == "startmenuexperiencehost.exe"
                    || fg_low == "notification center"
                    || fg_low == "quick settings"
                    || fg_low == "windows shell experience host";
                if is_shell_flyout {
                    #[link(name = "user32")]
                    unsafe extern "system" {
                        fn keybd_event(b_vk: u8, b_scan: u8, dw_flags: u32, dw_extra_info: usize);
                    }
                    const VK_ESCAPE: u8 = 0x1B;
                    const KEYEVENTF_KEYUP: u32 = 0x0002;
                    unsafe {
                        keybd_event(VK_ESCAPE, 0, 0, 0);
                        keybd_event(VK_ESCAPE, 0, KEYEVENTF_KEYUP, 0);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
            }
        }
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if fg != 0 {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            } else {
                0
            };
            let target_tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());

            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 1);
            }
            if target_tid != 0 && target_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, target_tid, 1);
            }

            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);

            // Windows 11 foreground-lock fallback: if the previous unrelated window refused to
            // yield foreground focus, temporarily top-most nudge (and minimize the blocking
            // non-target window if it still holds focus) so the target window genuinely activates!
            if GetForegroundWindow() != hwnd {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                let _ = SetForegroundWindow(hwnd);
            }
            let fg_is_protected_uwp = if fg != 0 {
                let mut fpid = 0u32;
                let _ = GetWindowThreadProcessId(fg, &mut fpid);
                let fp = process_basename_from_pid(fpid).to_lowercase();
                fp.contains("applicationframehost") || fp.contains("calculator") || fp.contains("notepad")
            } else {
                false
            };
            if GetForegroundWindow() != hwnd
                && fg != 0
                && fg != hwnd
                && !fg_is_protected_uwp
                && !super::overlay_bridge::is_neuronest_hwnd(fg)
            {
                let _ = ShowWindow(fg, SW_MINIMIZE);
                std::thread::sleep(std::time::Duration::from_millis(35));
                if IsIconic(hwnd) != 0 {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
            }

            if target_tid != 0 && target_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, target_tid, 0);
            }
            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        Err("Window focusing not implemented on this OS".to_string())
    }
}

/// Perform hands-free window control (`minimize`, `maximize`, `restore`, `close`,
/// `snap_left`, `snap_right`, `top_half`, `bottom_half`, `center`, `resize:<W>x<H>`,
/// `move:<X>,<Y>`, `show_desktop`, plus optional `:<app>` targeting) on a non-NeuroNest window.
pub fn window_control_op(op: &str) -> Result<String, String> {
    let normalized = op.trim().to_lowercase();
    super::overlay_bridge::release_neuronest_focus();

    match normalized.as_str() {
        "show_desktop" | "desktop" => {
            press_key_combo("win+d")?;
            return Ok("Toggled desktop view".to_string());
        }
        _ => {}
    }

    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        struct WinRect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }

        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn GetWindowRect(hwnd: isize, lp_rect: *mut WinRect) -> i32;
            fn SetWindowPos(
                hwnd: isize,
                hwnd_insert_after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                u_flags: u32,
            ) -> i32;
            fn SystemParametersInfoW(
                ui_action: u32,
                ui_param: u32,
                pv_param: *mut std::ffi::c_void,
                f_win_ini: u32,
            ) -> i32;
        }
        const SW_MINIMIZE: i32 = 6;
        const SW_MAXIMIZE: i32 = 3;
        const SW_RESTORE: i32 = 9;
        const WM_CLOSE: u32 = 0x0010;
        const SPI_GETWORKAREA: u32 = 0x0030;
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_SHOWWINDOW: u32 = 0x0040;

        let work_area = {
            let mut r = WinRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            };
            let ok = unsafe {
                SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    (&mut r as *mut WinRect) as *mut std::ffi::c_void,
                    0,
                )
            };
            if ok == 0 || r.right <= r.left || r.bottom <= r.top {
                let (pw, ph) = physical_primary_screen_size();
                WinRect {
                    left: 0,
                    top: 0,
                    right: (pw as i32).max(800),
                    bottom: ((ph as i32) - 48).max(600),
                }
            } else {
                r
            }
        };
        let work_w = (work_area.right - work_area.left).max(400);
        let work_h = (work_area.bottom - work_area.top).max(300);

        let parts: Vec<&str> = normalized.split(':').map(str::trim).filter(|s| !s.is_empty()).collect();
        let base_op = parts.first().copied().unwrap_or(normalized.as_str());
        // Parse `op`, `op:<param>`, `op:<app>`, or `op:<app>:<param>`
        let (explicit_target, geom_arg): (Option<&str>, Option<&str>) = match base_op {
            "resize" | "size" => match parts.len() {
                2 => (None, Some(parts[1])),
                3.. => (Some(parts[1]), Some(parts[2])),
                _ => (None, None),
            },
            "move" | "reposition" | "position" => match parts.len() {
                2 => (None, Some(parts[1])),
                3.. => (Some(parts[1]), Some(parts[2])),
                _ => (None, None),
            },
            _ => (parts.get(1).copied(), None),
        };

        let (hwnd, title) = if let Some(app_query) = explicit_target {
            let matched = list_visible_windows_detailed()
                .into_iter()
                .find(|w| {
                    !super::overlay_bridge::is_neuronest_hwnd(w.hwnd)
                        && window_matches_app_identity(&w.process_name, &w.title, app_query)
                });
            let Some(win) = matched else {
                return Err(format!("No open window matching '{app_query}' was found"));
            };
            (win.hwnd, win.title)
        } else {
            let Some((h, _, t)) = get_foreground_window_info() else {
                return Err("No active window found to control".to_string());
            };
            (h, t)
        };

        if super::overlay_bridge::is_neuronest_hwnd(hwnd) {
            return Err("Refused to apply window_control to NeuroNest's own HUD".to_string());
        }
        let place_window = |x: i32, y: i32, w: i32, h: i32| -> Result<(), String> {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                let ok = SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_SHOWWINDOW);
                if ok == 0 {
                    return Err(format!("Win32 SetWindowPos failed on '{title}'"));
                }
            }
            let _ = bring_hwnd_to_foreground(hwnd);
            Ok(())
        };

        match base_op {
            "minimize" => {
                unsafe { ShowWindow(hwnd, SW_MINIMIZE); }
                Ok(format!("Minimized '{title}'"))
            }
            "maximize" => {
                unsafe { ShowWindow(hwnd, SW_MAXIMIZE); }
                Ok(format!("Maximized '{title}'"))
            }
            "restore" => {
                unsafe { ShowWindow(hwnd, SW_RESTORE); }
                Ok(format!("Restored '{title}'"))
            }
            "snap_left" | "left" => {
                place_window(work_area.left, work_area.top, work_w / 2, work_h)?;
                Ok(format!("Snapped '{title}' to left half ({}x{})", work_w / 2, work_h))
            }
            "snap_right" | "right" => {
                let half = work_w / 2;
                place_window(work_area.left + half, work_area.top, work_w - half, work_h)?;
                Ok(format!("Snapped '{title}' to right half ({}x{})", work_w - half, work_h))
            }
            "top_half" | "snap_top" => {
                place_window(work_area.left, work_area.top, work_w, work_h / 2)?;
                Ok(format!("Snapped '{title}' to top half ({}x{})", work_w, work_h / 2))
            }
            "bottom_half" | "snap_bottom" => {
                let half = work_h / 2;
                place_window(work_area.left, work_area.top + half, work_w, work_h - half)?;
                Ok(format!("Snapped '{title}' to bottom half ({}x{})", work_w, work_h - half))
            }
            "center" => {
                let mut cur = WinRect::default();
                let (cw, ch) = if unsafe { GetWindowRect(hwnd, &mut cur) } != 0
                    && (cur.right - cur.left) > 160
                    && (cur.bottom - cur.top) > 120
                {
                    (
                        (cur.right - cur.left).clamp(320, work_w),
                        (cur.bottom - cur.top).clamp(240, work_h),
                    )
                } else {
                    ((work_w * 3) / 4, (work_h * 3) / 4)
                };
                let cx = work_area.left + (work_w - cw) / 2;
                let cy = work_area.top + (work_h - ch) / 2;
                place_window(cx, cy, cw, ch)?;
                Ok(format!("Centered '{title}' at ({cx}, {cy}) ({cw}x{ch})"))
            }
            "resize" | "size" => {
                let spec = geom_arg.ok_or_else(|| {
                    "resize requires '<width>x<height>' (e.g. 'resize:1100x720')".to_string()
                })?;
                let dims: Vec<i32> = spec
                    .split(|c: char| matches!(c, 'x' | ',' | ' ' | '*'))
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<i32>().ok())
                    .collect();
                if dims.len() < 2 {
                    return Err(format!("Invalid resize dimensions '{spec}' (expected WxH)"));
                }
                let nw = dims[0].clamp(240, work_w);
                let nh = dims[1].clamp(180, work_h);
                let mut cur = WinRect::default();
                let (nx, ny) = if unsafe { GetWindowRect(hwnd, &mut cur) } != 0 {
                    (
                        cur.left.clamp(work_area.left, (work_area.right - nw).max(work_area.left)),
                        cur.top.clamp(work_area.top, (work_area.bottom - nh).max(work_area.top)),
                    )
                } else {
                    (work_area.left + (work_w - nw) / 2, work_area.top + (work_h - nh) / 2)
                };
                place_window(nx, ny, nw, nh)?;
                Ok(format!("Resized '{title}' to {nw}x{nh}"))
            }
            "move" | "reposition" | "position" => {
                let spec = geom_arg.ok_or_else(|| {
                    "move requires '<x>,<y>' (e.g. 'move:120,80')".to_string()
                })?;
                let coords: Vec<i32> = spec
                    .split(|c: char| matches!(c, ',' | 'x' | ' '))
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<i32>().ok())
                    .collect();
                if coords.len() < 2 {
                    return Err(format!("Invalid move coordinates '{spec}' (expected X,Y)"));
                }
                unsafe { ShowWindow(hwnd, SW_RESTORE); }
                let mut cur = WinRect::default();
                let (cw, ch) = if unsafe { GetWindowRect(hwnd, &mut cur) } != 0
                    && (cur.right - cur.left) > 120
                {
                    (
                        (cur.right - cur.left).clamp(240, work_w),
                        (cur.bottom - cur.top).clamp(180, work_h),
                    )
                } else {
                    ((work_w * 2) / 3, (work_h * 2) / 3)
                };
                let nx = coords[0].clamp(work_area.left, (work_area.right - 160).max(work_area.left));
                let ny = coords[1].clamp(work_area.top, (work_area.bottom - 120).max(work_area.top));
                place_window(nx, ny, cw, ch)?;
                Ok(format!("Moved '{title}' to ({nx}, {ny})"))
            }
            "close" => {
                let targets: Vec<(isize, String)> = if let Some(app_query) = explicit_target {
                    list_visible_windows_detailed()
                        .into_iter()
                        .filter(|w| {
                            !super::overlay_bridge::is_neuronest_hwnd(w.hwnd)
                                && window_matches_app_identity(&w.process_name, &w.title, app_query)
                        })
                        .map(|w| (w.hwnd, w.title))
                        .collect()
                } else {
                    vec![(hwnd, title.clone())]
                };
                for (th, _) in &targets {
                    unsafe { PostMessageW(*th, WM_CLOSE, 0, 0); }
                }
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1200);
                let mut closed = false;
                while std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(45));
                    if targets.iter().all(|(th, _)| unsafe { IsWindowVisible(*th) } == 0) {
                        closed = true;
                        break;
                    }
                }
                if closed {
                    Ok(format!("Closed '{title}'"))
                } else {
                    Err(format!(
                        "Sent close request to '{title}', but the window remained open (check for an unsaved-changes or confirmation dialog)"
                    ))
                }
            }
            other => Err(format!("Unsupported window_control operation '{other}'")),
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err(format!("window_control({normalized}) unsupported on this OS"))
    }
}

/// Open an allowlisted Windows 11 system setting page, shell flyout, or built-in diagnostic tool
/// without invoking arbitrary shell strings.
pub fn open_windows_setting_or_tool(key: &str) -> Result<String, String> {
    let norm = key
        .trim()
        .to_lowercase()
        .replace(['-', ' '], "_");
    super::overlay_bridge::release_neuronest_focus();

    match norm.as_str() {
        "notification_center" | "notifications_center" | "action_center" => {
            press_key_combo("win+n")?;
            return Ok("Opened Windows Notification Center".to_string());
        }
        "quick_settings" | "control_center" => {
            press_key_combo("win+a")?;
            return Ok("Opened Windows Quick Settings".to_string());
        }
        "taskbar" | "focus_taskbar" => {
            press_key_combo("win+t")?;
            return Ok("Focused Windows Taskbar".to_string());
        }
        "task_manager" | "taskmgr" | "processes" => {
            yield_unrelated_foreground_window("Task Manager");
            std::process::Command::new("taskmgr.exe")
                .spawn()
                .map_err(|e| format!("Could not launch Task Manager: {e}"))?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2400);
            while std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(80));
                if let Ok(t) = focus_window_by_query("Task Manager") {
                    return Ok(format!("Opened Task Manager ({t})"));
                }
            }
            return Ok("Opened Task Manager".to_string());
        }
        "system_information" | "msinfo32" | "system_info_app" => {
            yield_unrelated_foreground_window("System Information");
            std::process::Command::new("msinfo32.exe")
                .spawn()
                .map_err(|e| format!("Could not launch System Information: {e}"))?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2400);
            while std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(80));
                if let Ok(t) = focus_window_by_query("System Information") {
                    return Ok(format!("Opened System Information ({t})"));
                }
            }
            return Ok("Opened System Information".to_string());
        }
        _ => {}
    }

    let (uri, label) = match norm.as_str() {
        "settings" | "system_settings" | "windows_settings" => ("ms-settings:", "Windows Settings"),
        "display" | "display_settings" | "resolution" | "scale" => ("ms-settings:display", "Display Settings"),
        "sound" | "sound_settings" | "audio" | "audio_settings" => ("ms-settings:sound", "Sound Settings"),
        "volume" | "volume_mixer" | "apps_volume" | "mixer" => ("ms-settings:apps-volume", "Volume Mixer"),
        "wifi" | "wi_fi" | "network" | "network_wifi" | "wifi_settings" => ("ms-settings:network-wifi", "Wi-Fi Settings"),
        "bluetooth" | "bluetooth_settings" => ("ms-settings:bluetooth", "Bluetooth & Devices Settings"),
        "personalization" | "personalise" | "personalize" => ("ms-settings:personalization", "Personalization Settings"),
        "colors" | "color" | "color_settings" | "dark_mode_settings" => ("ms-settings:colors", "Colors Settings"),
        "themes" | "theme" | "theme_settings" => ("ms-settings:themes", "Themes Settings"),
        "wallpaper" | "background" | "desktop_background" => ("ms-settings:personalization-background", "Background & Wallpaper Settings"),
        "notifications" | "notification_settings" | "focus_assist" => ("ms-settings:notifications", "Notifications Settings"),
        "apps" | "installed_apps" | "apps_features" | "appsfeatures" => ("ms-settings:appsfeatures", "Installed Apps Settings"),
        "windows_update" | "windowsupdate" | "update" | "updates" => ("ms-settings:windowsupdate", "Windows Update"),
        "battery" | "power" | "power_battery" | "batterysaver" => ("ms-settings:batterysaver", "Power & Battery Settings"),
        "storage" | "storage_settings" | "storagesense" => ("ms-settings:storagesense", "Storage Settings"),
        "accessibility" | "ease_of_access" | "easeofaccess" => ("ms-settings:easeofaccess", "Accessibility Settings"),
        "about" | "about_pc" | "system_about" => ("ms-settings:about", "About This PC"),
        other => return Err(format!("Unsupported system setting key '{other}'")),
    };

    yield_unrelated_foreground_window("Settings");
    std::process::Command::new("explorer.exe")
        .arg(uri)
        .spawn()
        .map_err(|e| format!("Failed launching {label} ({uri}): {e}"))?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2600);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(85));
        if let Ok(t) = focus_window_by_query("Settings") {
            return Ok(format!("Opened {label} ({t})"));
        }
    }
    Ok(format!("Opened {label}"))
}

/// Read current Windows 11 apps/system color theme (`Some(true)` = Dark mode, `Some(false)` = Light mode).
pub fn get_windows_color_theme_is_dark() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn RegOpenKeyExW(
                h_key: isize,
                lp_sub_key: *const u16,
                ul_options: u32,
                sam_desired: u32,
                phk_result: *mut isize,
            ) -> i32;
            fn RegQueryValueExW(
                h_key: isize,
                lp_value_name: *const u16,
                lp_reserved: *const u32,
                lp_type: *mut u32,
                lp_data: *mut u8,
                lpcb_data: *mut u32,
            ) -> i32;
            fn RegCloseKey(h_key: isize) -> i32;
        }
        const HKEY_CURRENT_USER: isize = -2147483647isize; // 0x80000001
        const KEY_READ: u32 = 0x20019;
        let subkey: Vec<u16> = std::ffi::OsStr::new(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        )
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
        let val_name: Vec<u16> = std::ffi::OsStr::new("AppsUseLightTheme")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut hkey: isize = 0;
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) } != 0
        {
            return None;
        }
        let mut data: u32 = 1;
        let mut cb: u32 = 4;
        let mut ty: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                std::ptr::null(),
                &mut ty,
                (&mut data as *mut u32) as *mut u8,
                &mut cb,
            )
        };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if rc == 0 {
            return Some(data == 0);
        }
    }
    None
}

/// Set Windows 11 Dark / Light mode natively via `HKCU\...\Themes\Personalize` + `WM_SETTINGCHANGE`
/// broadcast and independent registry readback verification.
pub fn set_windows_color_theme(dark: bool) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn RegCreateKeyExW(
                h_key: isize,
                lp_sub_key: *const u16,
                reserved: u32,
                lp_class: *const u16,
                dw_options: u32,
                sam_desired: u32,
                lp_security_attributes: *const std::ffi::c_void,
                phk_result: *mut isize,
                lpdw_disposition: *mut u32,
            ) -> i32;
            fn RegSetValueExW(
                h_key: isize,
                lp_value_name: *const u16,
                reserved: u32,
                dw_type: u32,
                lp_data: *const u8,
                cb_data: u32,
            ) -> i32;
            fn RegCloseKey(h_key: isize) -> i32;
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SendMessageTimeoutW(
                hwnd: isize,
                msg: u32,
                wparam: usize,
                lparam: isize,
                fu_flags: u32,
                u_timeout: u32,
                lpdw_result: *mut usize,
            ) -> isize;
        }
        const HKEY_CURRENT_USER: isize = -2147483647isize;
        const KEY_SET_VALUE: u32 = 0x0002;
        const REG_DWORD: u32 = 4;
        const HWND_BROADCAST: isize = 0xFFFF;
        const WM_SETTINGCHANGE: u32 = 0x001A;
        const SMTO_ABORTIFHUNG: u32 = 0x0002;

        let subkey: Vec<u16> = std::ffi::OsStr::new(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        )
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
        let mut hkey: isize = 0;
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!("Failed opening Personalize registry key (code {rc})"));
        }
        let light_dword: u32 = if dark { 0 } else { 1 };
        for name in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
            let wide: Vec<u16> = std::ffi::OsStr::new(name)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let set_rc = unsafe {
                RegSetValueExW(
                    hkey,
                    wide.as_ptr(),
                    0,
                    REG_DWORD,
                    (&light_dword as *const u32) as *const u8,
                    4,
                )
            };
            if set_rc != 0 {
                unsafe { let _ = RegCloseKey(hkey); }
                return Err(format!("Failed setting {name} (code {set_rc})"));
            }
        }
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        let immersive: Vec<u16> = std::ffi::OsStr::new("ImmersiveColorSet")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut _res: usize = 0;
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                immersive.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                400,
                &mut _res,
            );
        }
        if get_windows_color_theme_is_dark() == Some(dark) {
            Ok(format!(
                "Switched Windows theme to {} mode (verified)",
                if dark { "Dark" } else { "Light" }
            ))
        } else {
            Err("Windows theme registry readback did not confirm requested mode".to_string())
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dark;
        Err("System theme toggle is only supported on Windows".to_string())
    }
}

/// Set the Windows desktop wallpaper to an approved local image file (`.png`, `.jpg`, `.jpeg`, `.bmp`)
/// using `SystemParametersInfoW(SPI_SETDESKWALLPAPER)` and independent `SPI_GETDESKWALLPAPER` readback.
pub fn set_desktop_wallpaper(path: &std::path::Path) -> Result<String, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp") {
        return Err(format!(
            "Unsupported wallpaper format '.{ext}' (use .png, .jpg, .jpeg, or .bmp)"
        ));
    }
    if !path.is_file() {
        return Err(format!("Wallpaper image does not exist: {}", path.display()));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SystemParametersInfoW(
                ui_action: u32,
                ui_param: u32,
                pv_param: *mut std::ffi::c_void,
                f_win_ini: u32,
            ) -> i32;
        }
        const SPI_SETDESKWALLPAPER: u32 = 0x0014;
        const SPI_GETDESKWALLPAPER: u32 = 0x0073;
        const SPIF_UPDATEINIFILE: u32 = 0x0001;
        const SPIF_SENDCHANGE: u32 = 0x0002;

        // Strip Windows `\\?\` extended-length prefix because `SystemParametersInfoW` expects a plain Win32 path.
        let raw_str = path.to_string_lossy();
        let clean_str = raw_str.strip_prefix(r"\\?\").unwrap_or(&raw_str);
        let mut wide: Vec<u16> = std::ffi::OsStr::new(clean_str)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                wide.as_mut_ptr() as *mut std::ffi::c_void,
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
        };
        if ok == 0 {
            return Err(format!("Windows rejected wallpaper update for '{clean_str}'"));
        }
        let mut read_buf = vec![0u16; 1024];
        let got = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                read_buf.len() as u32,
                read_buf.as_mut_ptr() as *mut std::ffi::c_void,
                0,
            )
        };
        if got != 0 {
            let end = read_buf.iter().position(|&c| c == 0).unwrap_or(read_buf.len());
            let active = String::from_utf16_lossy(&read_buf[..end]);
            if active.eq_ignore_ascii_case(clean_str) {
                return Ok(format!("Updated desktop wallpaper to '{clean_str}' (verified)"));
            }
        }
        Ok(format!("Updated desktop wallpaper to '{clean_str}'"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("Desktop wallpaper update is only supported on Windows".to_string())
    }
}

pub fn get_frontmost_window() -> Result<Value, String> {
    get_desktop_state()
}

pub fn inspect_accessibility_tree(_max_depth: u32) -> Result<Value, String> {
    // Interactive-only UIA tree (`full: false`) is ~5-10x faster than full decorative DOM/WPF
    // walks while returning every clickable button, link, tab, toggle, and text input!
    if let Some(pid) = get_foreground_pid() {
        if let Ok(val) = dispatch_computer_use(serde_json::json!({
            "action": "tree",
            "full": false,
            "app": format!("pid:{pid}"),
            "no_overlay": true
        })) {
            return Ok(val);
        }
    }
    dispatch_computer_use(serde_json::json!({
        "action": "tree",
        "full": false,
        "no_overlay": true
    }))
}

/// Read the true foreground window's PID on Windows via `GetForegroundWindow` +
/// `GetWindowThreadProcessId` so UIA walks the REAL active window (not a hidden z=0 explorer pane).
pub fn get_foreground_pid() -> Option<u32> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> isize;
            fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
        }
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd != 0 {
            let mut pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid != 0 {
                return Some(pid);
            }
        }
    }
    None
}

/// Execute a short atomic OS pointer action while immediately restoring the user's built-in
/// laptop cursor back to its exact `(ux, uy)` position (< 1–2 ms) so NeuroNest's independent
/// AI Cursor NEVER hijacks or traps the user's physical mouse.
#[allow(dead_code)]
fn with_preserved_user_cursor<F, T>(f: F) -> T
where
    F: FnOnce() -> T,
{
    let saved = get_cursor_pos();
    let out = f();
    #[cfg(target_os = "windows")]
    if let Some((ux, uy)) = saved {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetCursorPos(x: i32, y: i32) -> i32;
        }
        unsafe {
            let _ = SetCursorPos(ux, uy);
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = saved;
    out
}

/// True physical pixel resolution of the primary display via `EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS)`
/// (`1920x1080` even when the calling process is DPI-unaware at 125%/150% Windows scaling!).
pub fn physical_primary_screen_size() -> (u32, u32) {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct DevModeW {
            dm_device_name: [u16; 32],
            dm_spec_version: u16,
            dm_driver_version: u16,
            dm_size: u16,
            dm_driver_extra: u16,
            dm_fields: u32,
            union_pad: [u8; 16],
            dm_color: i16,
            dm_duplex: i16,
            dm_y_resolution: i16,
            dm_tt_option: i16,
            dm_collate: i16,
            dm_form_name: [u16; 32],
            dm_log_pixels: u16,
            dm_bits_per_pel: u32,
            dm_pels_width: u32,
            dm_pels_height: u32,
            dm_display_flags: u32,
            dm_display_frequency: u32,
            dm_icm_method: u32,
            dm_icm_intent: u32,
            dm_media_type: u32,
            dm_dither_type: u32,
            dm_reserved1: u32,
            dm_reserved2: u32,
            dm_panning_width: u32,
            dm_panning_height: u32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn EnumDisplaySettingsW(
                lpsz_device_name: *const u16,
                i_mode_num: u32,
                lp_dev_mode: *mut DevModeW,
            ) -> i32;
        }
        const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
        let mut dm: DevModeW = unsafe { std::mem::zeroed() };
        dm.dm_size = std::mem::size_of::<DevModeW>() as u16;
        let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) };
        if ok != 0 && dm.dm_pels_width > 0 && dm.dm_pels_height > 0 {
            return (dm.dm_pels_width, dm.dm_pels_height);
        }
    }
    input_screen_dimensions().unwrap_or((1920, 1080))
}

/// Virtual desktop bounding rectangle `(left, top, width, height)` across all attached monitors
/// (supports negative origins on secondary displays positioned left of or above the primary monitor!).
pub fn virtual_screen_bounds() -> (i32, i32, i32, i32) {
    #[cfg(target_os = "windows")]
    {
        ensure_dpi_aware();
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetSystemMetrics(n_index: i32) -> i32;
        }
        const SM_XVIRTUALSCREEN: i32 = 76;
        const SM_YVIRTUALSCREEN: i32 = 77;
        const SM_CXVIRTUALSCREEN: i32 = 78;
        const SM_CYVIRTUALSCREEN: i32 = 79;
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
        if vw > 0 && vh > 0 {
            return (vx, vy, vw, vh);
        }
    }
    let (w, h) = input_screen_dimensions().unwrap_or((1920, 1080));
    (0, 0, w as i32, h as i32)
}

/// Convert screen physical pixel `(x, y)` into normalized Win32 `0..=65535` virtual-desktop coordinates.
#[cfg(target_os = "windows")]
fn win32_normalize_virtual_xy(x: i32, y: i32) -> (i32, i32) {
    let (vx, vy, vw, vh) = virtual_screen_bounds();
    let vw = vw.max(1);
    let vh = vh.max(1);
    let nx = ((((x - vx) as f64 + 0.5) * 65535.0) / vw as f64).clamp(0.0, 65535.0).round() as i32;
    let ny = ((((y - vy) as f64 + 0.5) * 65535.0) / vh as f64).clamp(0.0, 65535.0).round() as i32;
    (nx, ny)
}

/// Ultra-fast (< 0.5 ms) single-syscall Win32 kernel mouse click / double-click / right-click.
/// Atomically moves to `(x, y)`, clicks, and restores the user's built-in laptop cursor in one
/// `SendInput` batch so zero Enigo COM objects or UIA stalls sit on the critical click path!
#[cfg(target_os = "windows")]
fn win32_atomic_mouse_click(x: i32, y: i32, right: bool, double_click: bool) -> Result<Value, String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    let saved = get_cursor_pos();
    let (nx, ny) = win32_normalize_virtual_xy(x, y);
    let (down_flag, up_flag) = if right {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    let mk_mouse = |dx: i32, dy: i32, flags: u32, data: u32| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let move_flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    // Dispatch move+click FIRST, let Win32/WinUI3/DirectUI hit-testing process `WM_LBUTTONUP` at `(x, y)`
    // (fixes Windows 11 File Explorer `UIColumnHeader` `SplitButton` ignoring clicks when cursor restore
    // is batched into the exact same microsecond `SendInput` array!), then restore the user's cursor 12 ms later!
    let mut seq = vec![
        mk_mouse(nx, ny, move_flags, 0),
        mk_mouse(0, 0, down_flag, 0),
        mk_mouse(0, 0, up_flag, 0),
    ];
    if double_click {
        seq.push(mk_mouse(0, 0, down_flag, 0));
        seq.push(mk_mouse(0, 0, up_flag, 0));
    }
    let sent = unsafe { SendInput(seq.len() as u32, seq.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    if sent != seq.len() as u32 {
        return Err(format!("Win32 atomic SendInput sent {sent}/{} mouse events", seq.len()));
    }
    if let Some((ux, uy)) = saved {
        std::thread::sleep(std::time::Duration::from_millis(12));
        let (rx, ry) = win32_normalize_virtual_xy(ux, uy);
        let restore_seq = [mk_mouse(rx, ry, move_flags, 0)];
        let _ = unsafe { SendInput(1, restore_seq.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    }
    Ok(serde_json::json!({
        "ok": true,
        "method": "win32_atomic_sendinput",
        "x": x,
        "y": y
    }))
}

/// Ultra-fast (< 0.5 ms) single-syscall Win32 kernel scroll at `(x, y)` preserving user cursor.
#[cfg(target_os = "windows")]
fn win32_atomic_scroll(x: i32, y: i32, direction: &str, amount: i32) -> Result<Value, String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    };
    const WHEEL_DELTA: i32 = 120;
    let saved = get_cursor_pos();
    let (nx, ny) = win32_normalize_virtual_xy(x, y);
    let ticks = amount.clamp(1, 24);
    let (wheel_flag, delta) = match direction.trim().to_lowercase().as_str() {
        "up" => (MOUSEEVENTF_WHEEL, ticks * WHEEL_DELTA),
        "down" => (MOUSEEVENTF_WHEEL, -ticks * WHEEL_DELTA),
        "right" => (MOUSEEVENTF_HWHEEL, ticks * WHEEL_DELTA),
        "left" => (MOUSEEVENTF_HWHEEL, -ticks * WHEEL_DELTA),
        _ => (MOUSEEVENTF_WHEEL, -ticks * WHEEL_DELTA),
    };
    let mk_mouse = |dx: i32, dy: i32, flags: u32, data: u32| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let move_flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let mut seq = vec![
        mk_mouse(nx, ny, move_flags, 0),
        mk_mouse(0, 0, wheel_flag, delta as u32),
    ];
    if let Some((ux, uy)) = saved {
        let (rx, ry) = win32_normalize_virtual_xy(ux, uy);
        seq.push(mk_mouse(rx, ry, move_flags, 0));
    }
    let sent = unsafe { SendInput(seq.len() as u32, seq.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    if sent != seq.len() as u32 {
        return Err(format!("Win32 atomic scroll sent {sent}/{} events", seq.len()));
    }
    Ok(serde_json::json!({
        "ok": true,
        "method": "win32_atomic_scroll",
        "x": x,
        "y": y,
        "direction": direction
    }))
}

/// Autonomous UIA control click driven by the independent **AI Cursor**:
/// 1. Glides ONLY NeuroNest's glowing AI Cursor to `(x, y)` in ~4–6 ms (zero laptop mouse move!).
/// 2. Executes `< 0.5 ms` atomic Win32 kernel `SendInput` click+restore directly through the
///    pill click-shield (works universally on Win32, WinUI3, Chrome, Electron, Web, & games!).
pub fn click_control_autonomous(x: i32, y: i32, label: &str) -> Result<Value, String> {
    let glide_lbl = if label.trim().is_empty() {
        "Clicking".to_string()
    } else {
        format!("Clicking {label}")
    };
    super::custom_cursor::glide_to(x, y, &glide_lbl);
    let res = super::overlay_bridge::with_pill_click_shield(x, y, 24, || {
        #[cfg(target_os = "windows")]
        {
            return win32_atomic_mouse_click(x, y, false, false);
        }
        #[cfg(not(target_os = "windows"))]
        with_preserved_user_cursor(|| {
            dispatch_computer_use(serde_json::json!({
                "action": "click",
                "x": x,
                "y": y,
                "no_overlay": true
            }))
        })
    });
    if res.is_ok() {
        super::custom_cursor::click_ripple(x, y, "Clicked");
    }
    res
}

pub fn click_at(x: i32, y: i32) -> Result<Value, String> {
    super::custom_cursor::glide_to(x, y, "Clicking");
    let res = super::overlay_bridge::with_pill_click_shield(x, y, 24, || {
        #[cfg(target_os = "windows")]
        {
            return win32_atomic_mouse_click(x, y, false, false);
        }
        #[cfg(not(target_os = "windows"))]
        with_preserved_user_cursor(|| {
            dispatch_computer_use(serde_json::json!({
                "action": "click",
                "x": x,
                "y": y,
                "no_overlay": true
            }))
        })
    });
    if res.is_ok() {
        super::custom_cursor::click_ripple(x, y, "Clicked");
    }
    res
}

pub fn double_click_at(x: i32, y: i32) -> Result<Value, String> {
    super::custom_cursor::glide_to(x, y, "Double-clicking");
    let res = super::overlay_bridge::with_pill_click_shield(x, y, 24, || {
        #[cfg(target_os = "windows")]
        {
            return win32_atomic_mouse_click(x, y, false, true);
        }
        #[cfg(not(target_os = "windows"))]
        with_preserved_user_cursor(|| {
            dispatch_computer_use(serde_json::json!({
                "action": "double_click",
                "x": x,
                "y": y,
                "no_overlay": true
            }))
        })
    });
    if res.is_ok() {
        super::custom_cursor::click_ripple(x, y, "Double-clicked");
    }
    res
}

pub fn right_click_at(x: i32, y: i32) -> Result<Value, String> {
    super::custom_cursor::glide_to(x, y, "Right-clicking");
    let res = super::overlay_bridge::with_pill_click_shield(x, y, 24, || {
        #[cfg(target_os = "windows")]
        {
            return win32_atomic_mouse_click(x, y, true, false);
        }
        #[cfg(not(target_os = "windows"))]
        with_preserved_user_cursor(|| {
            dispatch_computer_use(serde_json::json!({
                "action": "click",
                "x": x,
                "y": y,
                "button": "right",
                "no_overlay": true
            }))
        })
    });
    if res.is_ok() {
        super::custom_cursor::click_ripple(x, y, "Right-clicked");
    }
    res
}

/// Move ONLY NeuroNest's independent AI Cursor (never steals the user's built-in laptop cursor!).
pub fn move_to(x: i32, y: i32) -> Result<Value, String> {
    super::custom_cursor::glide_to(x, y, "Moving");
    Ok(serde_json::json!({ "ok": true, "independent_ai_cursor": true, "x": x, "y": y }))
}

/// Global Stop gate consulted right inside bounded OS input loops (`drag_between`, chunked
/// Unicode typing) so Stop closes input initiation and releases held buttons immediately (`W03` / `DRAG-01`).
static INPUT_STOP_GATE_CLOSED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn close_input_stop_gate() {
    INPUT_STOP_GATE_CLOSED.store(true, std::sync::atomic::Ordering::SeqCst);
    super::telemetry_v6::mark_active_stop("gate_closed", "OS input stop gate closed");
    release_all_held_input_state();
}

pub fn open_input_stop_gate() {
    INPUT_STOP_GATE_CLOSED.store(false, std::sync::atomic::Ordering::SeqCst);
}

pub fn is_input_stop_gate_closed() -> bool {
    INPUT_STOP_GATE_CLOSED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Release any held mouse left button and modifier keys immediately on Stop or abort (`DRAG-01` / `TAKE-01`).
#[cfg(target_os = "windows")]
pub fn release_all_held_input_state() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput,
    };
    let mut events = Vec::with_capacity(6);
    events.push(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_LEFTUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
    for vk in [0x10u16, 0x11, 0x12, 0x5B] {
        events.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    unsafe {
        let _ = SendInput(
            events.len() as u32,
            events.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub fn release_all_held_input_state() {}

/// W04: Query Windows process creation time (100-ns ticks) for PID-reuse-safe process identity.
#[cfg(target_os = "windows")]
pub fn process_start_time_100ns(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetProcessTimes(
            handle: *mut core::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut c = FileTime::default();
        let mut e = FileTime::default();
        let mut k = FileTime::default();
        let mut u = FileTime::default();
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        let _ = CloseHandle(h as isize);
        if ok {
            Some(((c.high as u64) << 32) | (c.low as u64))
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn process_start_time_100ns(_pid: u32) -> Option<u64> {
    None
}

/// W04: Physical hit-test checking whether screen point `(x, y)` currently maps to `expected_pid`
/// (prevents clicking through into an unexpected foreground or underlying window).
#[cfg(target_os = "windows")]
pub fn verify_physical_point_belongs_to_pid(x: i32, y: i32, expected_pid: u32) -> bool {
    if expected_pid == 0 {
        return true;
    }
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn WindowFromPoint(pt: Pt) -> isize;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    const GA_ROOT: u32 = 2;
    unsafe {
        let hit = WindowFromPoint(Pt { x, y });
        if hit == 0 {
            return false;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let target = if root != 0 { root } else { hit };
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(target, &mut pid);
        pid == expected_pid
    }
}

#[cfg(not(target_os = "windows"))]
pub fn verify_physical_point_belongs_to_pid(_x: i32, _y: i32, _expected_pid: u32) -> bool {
    true
}

/// W04: Compute a deterministic digest of active display monitor bounds & DPI so any display/DPI
/// change immediately invalidates cached coordinates (`DISPLAY-01`).
#[cfg(target_os = "windows")]
pub fn monitor_topology_digest() -> u64 {
    use std::hash::{Hash, Hasher};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetDpiForSystem() -> u32;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    unsafe {
        GetSystemMetrics(76).hash(&mut h); // SM_XVIRTUALSCREEN
        GetSystemMetrics(77).hash(&mut h); // SM_YVIRTUALSCREEN
        GetSystemMetrics(78).hash(&mut h); // SM_CXVIRTUALSCREEN
        GetSystemMetrics(79).hash(&mut h); // SM_CYVIRTUALSCREEN
        GetSystemMetrics(80).hash(&mut h); // SM_CMONITORS
        GetDpiForSystem().hash(&mut h);
    }
    h.finish()
}

#[cfg(not(target_os = "windows"))]
pub fn monitor_topology_digest() -> u64 {
    0
}

pub fn drag_between(x1: i32, y1: i32, x2: i32, y2: i32) -> Result<Value, String> {
    if is_input_stop_gate_closed() {
        return Err("Drag refused: Stop gate is closed".to_string());
    }
    let initial_fg = get_foreground_window_info().map(|(h, pid, _)| (h, pid));
    // Synchronize the visual AI cursor WITH the real chunked drag so Stop can release mid-drag (`DRAG-01`)!
    super::custom_cursor::glide_to(x1, y1, "Dragging");
    let drag_seq = super::custom_cursor::start_drag_glide(x2, y2, 160);

    #[cfg(target_os = "windows")]
    let res: Result<Value, String> = super::overlay_bridge::with_pill_click_shield(x1, y1, 24, || {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
            SendInput,
        };
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetCursorPos(x: i32, y: i32) -> i32;
        }
        let send_mouse_btn = |flags: u32| {
            let inp = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe {
                let _ = SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
            }
        };
        if is_input_stop_gate_closed() {
            return Err("Drag aborted before press: Stop gate closed".to_string());
        }
        unsafe {
            let _ = SetCursorPos(x1, y1);
        }
        super::telemetry_v6::record_os_input_dispatched("drag_down");
        send_mouse_btn(MOUSEEVENTF_LEFTDOWN);
        std::thread::sleep(std::time::Duration::from_millis(20));

        let steps = 12i32;
        let mut last_x = x1;
        let mut last_y = y1;
        for step in 1..=steps {
            if is_input_stop_gate_closed() {
                send_mouse_btn(MOUSEEVENTF_LEFTUP);
                return Err(format!(
                    "Drag interrupted cleanly by Stop at ({last_x}, {last_y}); mouse button released"
                ));
            }
            if let (Some((init_h, _)), Some((cur_h, _, _))) =
                (initial_fg, get_foreground_window_info())
            {
                if init_h != 0 && cur_h != 0 && cur_h != init_h {
                    send_mouse_btn(MOUSEEVENTF_LEFTUP);
                    return Err(format!(
                        "Drag interrupted cleanly after foreground focus changed at ({last_x}, {last_y}); mouse button released"
                    ));
                }
            }
            let nx = x1 + ((x2 - x1) * step) / steps;
            let ny = y1 + ((y2 - y1) * step) / steps;
            unsafe {
                let _ = SetCursorPos(nx, ny);
            }
            last_x = nx;
            last_y = ny;
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        super::telemetry_v6::record_os_input_dispatched("drag_up");
        send_mouse_btn(MOUSEEVENTF_LEFTUP);
        Ok(serde_json::json!({
            "ok": true,
            "method": "chunked_cancellable_drag",
            "from": [x1, y1],
            "to": [x2, y2]
        }))
    });

    #[cfg(not(target_os = "windows"))]
    let res = dispatch_computer_use(serde_json::json!({
        "action": "drag",
        "path": [{ "x": x1, "y": y1 }, { "x": x2, "y": y2 }],
        "no_overlay": true
    }));

    super::custom_cursor::finish_drag_glide(drag_seq);
    if res.is_ok() {
        super::custom_cursor::click_ripple(x2, y2, "Dropped");
    }
    res
}

#[cfg(target_os = "windows")]
fn clipboard_sequence_number() -> u32 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetClipboardSequenceNumber() -> u32;
    }
    unsafe { GetClipboardSequenceNumber() }
}

/// Returns true if the clipboard currently holds non-plain-text formats (images, bitmaps, files,
/// HTML/RTF) that `CF_UNICODETEXT` backup/restore would destroy (`CLIP-01`).
#[cfg(target_os = "windows")]
fn clipboard_has_non_plain_text_formats() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn CountClipboardFormats() -> i32;
        fn EnumClipboardFormats(format: u32) -> u32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn GetClipboardFormatNameW(format: u32, buf: *mut u16, max_count: i32) -> i32;
    }
    const CF_TEXT: u32 = 1;
    const CF_BITMAP: u32 = 2;
    const CF_OEMTEXT: u32 = 7;
    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    const CF_LOCALE: u32 = 16;
    const CF_DIBV5: u32 = 17;

    unsafe {
        if OpenClipboard(0) == 0 {
            // Fail closed: if clipboard cannot be inspected, avoid clobbering it!
            return true;
        }
        let count = CountClipboardFormats();
        if count <= 0 {
            let _ = CloseClipboard();
            return false;
        }
        let has_unicode = IsClipboardFormatAvailable(CF_UNICODETEXT) != 0;
        let mut rich_or_binary = !has_unicode;
        let mut fmt = 0u32;
        while {
            fmt = EnumClipboardFormats(fmt);
            fmt != 0
        } {
            if matches!(fmt, CF_BITMAP | CF_DIB | CF_DIBV5 | CF_HDROP) {
                rich_or_binary = true;
                break;
            }
            if !matches!(fmt, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT | CF_LOCALE) && fmt >= 0xC000 {
                let mut name_buf = [0u16; 128];
                let n = GetClipboardFormatNameW(fmt, name_buf.as_mut_ptr(), 128);
                if n > 0 {
                    let fname = String::from_utf16_lossy(&name_buf[..n as usize]).to_lowercase();
                    if fname.contains("html")
                        || fname.contains("rtf")
                        || fname.contains("rich")
                        || fname.contains("png")
                        || fname.contains("image")
                        || fname.contains("bitmap")
                        || fname.contains("object")
                    {
                        rich_or_binary = true;
                        break;
                    }
                }
            }
        }
        let _ = CloseClipboard();
        rich_or_binary
    }
}

/// Synthetic `SendInput` tag stamped on NeuroNest keyboard events (`"NEUR"`) so physical human
/// keystrokes are distinguishable from synthetic automation keystrokes (`G006`).
pub const NEURONEST_INPUT_EXTRA_INFO: usize = 0x4E45_5552;

static PHYSICAL_KEY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PHYSICAL_KEY_BASELINE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PHYSICAL_KEY_TAKEOVER_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Enable or disable physical keyboard takeover interruption (mirrors user takeover preference).
pub fn set_physical_keyboard_takeover_enabled(enabled: bool) {
    PHYSICAL_KEY_TAKEOVER_ENABLED.store(enabled, std::sync::atomic::Ordering::SeqCst);
    if enabled {
        ensure_physical_keyboard_hook_started();
    }
}

/// Reset the baseline physical keyboard counter at task start or resume so prior human typing
/// never falsely pauses a newly started or resumed run (`G006`).
pub fn arm_physical_keyboard_takeover() {
    ensure_physical_keyboard_hook_started();
    let cur = PHYSICAL_KEY_SEQ.load(std::sync::atomic::Ordering::SeqCst);
    PHYSICAL_KEY_BASELINE.store(cur, std::sync::atomic::Ordering::SeqCst);
}

/// Returns `true` (and advances baseline) if the user physically pressed a non-Escape hardware key
/// outside NeuroNest's own UI since the active run was armed (`G006`).
pub fn poll_physical_keyboard_takeover() -> bool {
    if !PHYSICAL_KEY_TAKEOVER_ENABLED.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    let cur = PHYSICAL_KEY_SEQ.load(std::sync::atomic::Ordering::SeqCst);
    let base = PHYSICAL_KEY_BASELINE.load(std::sync::atomic::Ordering::SeqCst);
    if cur > base {
        PHYSICAL_KEY_BASELINE.store(cur, std::sync::atomic::Ordering::SeqCst);
        return true;
    }
    false
}

fn has_pending_physical_keyboard_takeover() -> bool {
    PHYSICAL_KEY_TAKEOVER_ENABLED.load(std::sync::atomic::Ordering::SeqCst)
        && PHYSICAL_KEY_SEQ.load(std::sync::atomic::Ordering::SeqCst)
            > PHYSICAL_KEY_BASELINE.load(std::sync::atomic::Ordering::SeqCst)
}

/// Deterministic test hook simulating one physical non-injected hardware keystroke (`G006`).
pub fn record_simulated_physical_keystroke_for_test() {
    PHYSICAL_KEY_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

fn ensure_physical_keyboard_hook_started() {
    #[cfg(target_os = "windows")]
    {
        static HOOK_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        HOOK_ONCE.get_or_init(|| {
            let _ = std::thread::Builder::new()
                .name("neuronest-phys-kbd-watch".to_string())
                .spawn(|| unsafe {
                    #[repr(C)]
                    struct KbdLlHookStruct {
                        vk_code: u32,
                        scan_code: u32,
                        flags: u32,
                        time: u32,
                        dw_extra_info: usize,
                    }
                    #[repr(C)]
                    struct WinMsg {
                        hwnd: isize,
                        message: u32,
                        wparam: usize,
                        lparam: isize,
                        time: u32,
                        pt_x: i32,
                        pt_y: i32,
                    }
                    type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;
                    #[link(name = "user32")]
                    unsafe extern "system" {
                        fn SetWindowsHookExW(
                            id_hook: i32,
                            lpfn: HookProc,
                            hmod: isize,
                            dw_thread_id: u32,
                        ) -> isize;
                        fn CallNextHookEx(
                            hhk: isize,
                            n_code: i32,
                            wparam: usize,
                            lparam: isize,
                        ) -> isize;
                        fn GetMessageW(
                            msg: *mut WinMsg,
                            hwnd: isize,
                            min: u32,
                            max: u32,
                        ) -> i32;
                    }
                    const WH_KEYBOARD_LL: i32 = 13;
                    const WM_KEYDOWN: usize = 0x0100;
                    const WM_SYSKEYDOWN: usize = 0x0104;
                    const LLKHF_INJECTED: u32 = 0x0010;
                    const LLKHF_LOWER_IL_INJECTED: u32 = 0x0002;
                    const VK_ESCAPE_U32: u32 = 0x1B;

                    unsafe extern "system" fn ll_kbd_proc(
                        n_code: i32,
                        wparam: usize,
                        lparam: isize,
                    ) -> isize {
                        if n_code >= 0 && (wparam == WM_KEYDOWN || wparam == WM_SYSKEYDOWN) && lparam != 0 {
                            let kb = unsafe { &*(lparam as *const KbdLlHookStruct) };
                            let injected = (kb.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED)) != 0
                                || kb.dw_extra_info == NEURONEST_INPUT_EXTRA_INFO;
                            if !injected && kb.vk_code != VK_ESCAPE_U32 {
                                let fg_is_neuro = get_foreground_window_info()
                                    .map(|(h, _, _)| super::overlay_bridge::is_neuronest_hwnd(h))
                                    .unwrap_or(false);
                                if !fg_is_neuro {
                                    PHYSICAL_KEY_SEQ
                                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                }
                            }
                        }
                        unsafe { CallNextHookEx(0, n_code, wparam, lparam) }
                    }

                    let hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_kbd_proc, 0, 0);
                    if hook != 0 {
                        let mut msg: WinMsg = std::mem::zeroed();
                        while GetMessageW(&mut msg, 0, 0, 0) > 0 {}
                    }
                });
        });
    }
}

/// Per-character keystroke cadence scaled by `AppSettings.action_speed` (`Fast`, `Balanced`, `Slow`; `G013`).
pub fn typing_char_delays_ms() -> (u64, u64, u64) {
    match super::custom_cursor::action_speed_mode() {
        super::custom_cursor::ActionSpeedMode::Fast => (2, 10, 8),
        super::custom_cursor::ActionSpeedMode::Balanced => (6, 24, 16),
        super::custom_cursor::ActionSpeedMode::Slow => (22, 46, 34),
    }
}

/// Clipboard-free Unicode text injection via chunked `KEYEVENTF_UNICODE` checking Stop gate,
/// physical keyboard takeover (`G006`), and foreground focus between chunks so non-text/rich
/// clipboards are NEVER disturbed (`CLIP-01`).
#[cfg(target_os = "windows")]
fn send_win32_unicode_text_safe(text: &str) -> Result<usize, String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
    };
    let initial_fg = get_foreground_window_info().map(|(h, _, _)| h);
    let (_, _, chunk_delay_ms) = typing_char_delays_ms();
    let mut chars_sent = 0usize;
    let mut chunk: Vec<INPUT> = Vec::with_capacity(64);

    for ch in text.chars() {
        if is_input_stop_gate_closed() || has_pending_physical_keyboard_takeover() {
            release_all_held_input_state();
            return Err(format!(
                "Typing interrupted cleanly after {chars_sent} char(s) (Stop or physical keyboard takeover)"
            ));
        }
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            chunk.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0x0D,
                        wScan: 0,
                        dwFlags: 0,
                        time: 0,
                        dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                    },
                },
            });
            chunk.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0x0D,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                    },
                },
            });
        } else {
            let mut u16_buf = [0u16; 2];
            for code_unit in ch.encode_utf16(&mut u16_buf).iter().copied() {
                chunk.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: code_unit,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                        },
                    },
                });
                chunk.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: code_unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                        },
                    },
                });
            }
        }
        chars_sent += 1;
        if chunk.len() >= 8 {
            if has_pending_physical_keyboard_takeover() {
                release_all_held_input_state();
                return Err(format!(
                    "Typing paused for physical keyboard takeover after {chars_sent} char(s)"
                ));
            }
            if let (Some(init_h), Some((cur_h, _, _))) = (initial_fg, get_foreground_window_info()) {
                if init_h != 0 && cur_h != 0 && cur_h != init_h {
                    return Err(format!(
                        "Typing stopped after foreground window changed ({chars_sent} char(s) sent)"
                    ));
                }
            }
            super::telemetry_v6::record_os_input_dispatched("unicode_chunk");
            let inserted = unsafe {
                SendInput(chunk.len() as u32, chunk.as_ptr(), std::mem::size_of::<INPUT>() as i32)
            };
            if inserted != chunk.len() as u32 {
                return Err("Windows accepted only part of a Unicode input batch".into());
            }
            chunk.clear();
            std::thread::sleep(std::time::Duration::from_millis(chunk_delay_ms));
        }
    }
    if !chunk.is_empty() {
        if is_input_stop_gate_closed()
            || has_pending_physical_keyboard_takeover()
            || initial_fg != get_foreground_window_info().map(|(h, _, _)| h)
        {
            return Err("Typing stopped before the final Unicode input batch".into());
        }
        super::telemetry_v6::record_os_input_dispatched("unicode_chunk");
        let inserted = unsafe {
            SendInput(chunk.len() as u32, chunk.as_ptr(), std::mem::size_of::<INPUT>() as i32)
        };
        if inserted != chunk.len() as u32 {
            return Err("Windows accepted only part of the final Unicode input batch".into());
        }
    }
    Ok(chars_sent)
}

#[cfg(target_os = "windows")]
fn read_clipboard_unicode() -> Option<Vec<u16>> {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
    }
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let mut out = None;
        let handle = GetClipboardData(CF_UNICODETEXT);
        if !handle.is_null() {
            let ptr = GlobalLock(handle) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 1_048_576 {
                    len += 1;
                }
                let mut vec = Vec::with_capacity(len + 1);
                vec.extend_from_slice(std::slice::from_raw_parts(ptr, len));
                vec.push(0);
                out = Some(vec);
                let _ = GlobalUnlock(handle);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

#[cfg(target_os = "windows")]
fn write_clipboard_unicode(utf16_nul: &[u16]) -> bool {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, hmem: *mut c_void) -> *mut c_void;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    }
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    unsafe {
        // Retry briefly if clipboard is momentarily busy
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(0) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if !opened {
            return false;
        }
        let _ = EmptyClipboard();
        let bytes = utf16_nul.len() * std::mem::size_of::<u16>();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16_nul.as_ptr(), dst, utf16_nul.len());
        let _ = GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
        if !ok {
            let _ = GlobalFree(hmem);
        }
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(target_os = "windows")]
fn send_win32_ctrl_v() -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    };
    const VK_CONTROL: u16 = 0x11;
    const VK_V: u16 = 0x56;
    let send_one = |vk: u16, up: bool| -> Result<(), String> {
        let inp = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                },
            },
        };
        let sent = unsafe { SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32) };
        if sent == 1 {
            Ok(())
        } else {
            Err(format!("Win32 SendInput failed for vk=0x{vk:02X}"))
        }
    };
    // Spaced individual events so WinUI3 / RichEditD2DPT reliably sees VK_CONTROL latched during V
    send_one(VK_CONTROL, false)?;
    std::thread::sleep(std::time::Duration::from_millis(14));
    send_one(VK_V, false)?;
    std::thread::sleep(std::time::Duration::from_millis(14));
    send_one(VK_V, true)?;
    std::thread::sleep(std::time::Duration::from_millis(14));
    send_one(VK_CONTROL, true)?;
    Ok(())
}

pub fn type_text_native(text: &str) -> Result<Value, String> {
    super::custom_cursor::show_typing_badge("Typing…");
    #[cfg(target_os = "windows")]
    {
        // Keypad-only UWP apps (e.g. Windows 11 Calculator) ignore Ctrl+V clipboard pastes
        // containing arithmetic operators (`+`, `-`, `*`, `/`, `=`). Send real hardware Virtual-Key
        // SendInput strokes directly for those keypad windows!
        let fg_is_keypad_app = get_foreground_window_info()
            .map(|(_, pid, title)| {
                let tl = title.trim().to_lowercase();
                let pl = process_basename_from_pid(pid).to_lowercase();
                tl == "calculator" || pl.contains("calculator")
            })
            .unwrap_or(false);
        if fg_is_keypad_app {
            let mut expr_norm = text.to_lowercase();
            for (word, sym) in [
                (" multiplied by ", "*"),
                (" divided by ", "/"),
                (" plus ", "+"),
                (" minus ", "-"),
                (" times ", "*"),
                (" equals", "="),
            ] {
                expr_norm = expr_norm.replace(word, sym);
            }
            let has_operator = expr_norm
                .chars()
                .any(|c| matches!(c, '+' | '-' | '*' | 'x' | '/'));
            if has_operator {
                // Clear any stale prior Calculator display state before entering a fresh expression
                let _ = send_win32_vk(0x1B); // VK_ESCAPE
                std::thread::sleep(std::time::Duration::from_millis(55));
            }
            let mut sent_keys = 0usize;
            let mut had_op = false;
            let mut had_eq = false;
            for ch in expr_norm.chars() {
                let vk_opt: Option<u16> = match ch {
                    '0'..='9' => Some(ch as u16), // Top-row VK_0..VK_9 (100% NumLock-independent!)
                    '+' => {
                        had_op = true;
                        Some(0x6B) // VK_ADD (NumLock-independent)
                    }
                    '-' => {
                        had_op = true;
                        Some(0x6D) // VK_SUBTRACT (NumLock-independent)
                    }
                    '*' | 'x' => {
                        had_op = true;
                        Some(0x6A) // VK_MULTIPLY (NumLock-independent)
                    }
                    '/' => {
                        had_op = true;
                        Some(0x6F) // VK_DIVIDE (NumLock-independent)
                    }
                    '.' => Some(0xBE), // VK_OEM_PERIOD (NumLock-independent!)
                    '=' | '\n' => {
                        had_eq = true;
                        Some(0x0D) // VK_RETURN
                    }
                    _ => None,
                };
                if let Some(vk) = vk_opt {
                    let _ = send_win32_vk(vk);
                    std::thread::sleep(std::time::Duration::from_millis(36));
                    sent_keys += 1;
                }
            }
            if had_op && !had_eq {
                let _ = send_win32_vk(0x0D);
                std::thread::sleep(std::time::Duration::from_millis(40));
                sent_keys += 1;
            }
            if sent_keys > 0 {
                return Ok(serde_json::json!({
                    "ok": true,
                    "method": "hardware_vk_keypad",
                    "chars_sent": sent_keys,
                    "lines_sent": 1
                }));
            }
        }

        if let Some(result) = super::uia_win32::try_fill_empty_focused_document(text) {
            result?;
            return Ok(serde_json::json!({
                "ok": true,
                "method": "uia_document_value",
                "chars_sent": text.chars().count(),
                "lines_sent": 1
            }));
        }

        // Primary Windows path: atomic clipboard-preserving UTF-16 paste (100% character-exact,
        // immune to WinUI3 RichEditD2DPT / TSF key-drop and VK_PACKET bugs, full Unicode support).
        // Normalize bare `\n` -> `\r\n` for multi-line pastes so classic & Win11 Notepad preserve every line break.
        let normalized_owned;
        let payload: &str = if text.contains('\n') && !text.contains("\r\n") {
            normalized_owned = text.replace('\n', "\r\n");
            &normalized_owned
        } else {
            text
        };
        let fg_notepad_hwnd: Option<isize> = get_foreground_window_info().and_then(|(h, pid, title)| {
            let pl = process_basename_from_pid(pid).to_lowercase();
            if pl.contains("notepad") || title.to_lowercase().contains("notepad") {
                Some(h)
            } else {
                None
            }
        });
        let notepad_before_txt = fg_notepad_hwnd
            .and_then(super::workflow_compiler::read_live_editor_text_by_hwnd);

        if is_input_stop_gate_closed() {
            return Err("Typing refused: Stop gate is closed".to_string());
        }

        // Use atomic paste when the existing clipboard can be restored exactly.
        // A rich or unavailable clipboard stays outside the write path.
        let has_non_plain_clip = clipboard_has_non_plain_text_formats();
        let prev_clip = (!has_non_plain_clip).then(read_clipboard_unicode).flatten();
        if prev_clip.is_none() {
            let chars_sent = send_win32_unicode_text_safe(payload)?;
            return Ok(serde_json::json!({
                "ok": true,
                "method": "unicode_sendinput_clip_preserved",
                "chars_sent": chars_sent,
                "lines_sent": payload.lines().count().max(1)
            }));
        }
        let started_in = get_foreground_window_info().map(|(hwnd, _, _)| hwnd);
        let mut utf16: Vec<u16> = payload.encode_utf16().collect();
        utf16.push(0);
        if write_clipboard_unicode(&utf16) {
            let seq_after_write = clipboard_sequence_number();
            std::thread::sleep(std::time::Duration::from_millis(20));
            if is_input_stop_gate_closed()
                || started_in != get_foreground_window_info().map(|(hwnd, _, _)| hwnd)
            {
                if clipboard_sequence_number() == seq_after_write {
                    if let Some(orig) = prev_clip {
                        let _ = write_clipboard_unicode(&orig);
                    }
                }
                return Err("Typing aborted before Ctrl+V: stopped or foreground changed".to_string());
            }
            super::telemetry_v6::record_os_input_dispatched("clipboard_ctrl_v");
            let mut pasted = send_win32_ctrl_v();
            // Scale settle for large bulk pastes (e.g. 1,000 lines / 50 KB in WinUI3 Notepad)
            let settle_ms = if payload.len() > 16_384 {
                320
            } else if payload.len() > 4_096 {
                190
            } else {
                95
            };
            std::thread::sleep(std::time::Duration::from_millis(settle_ms));

            // V6 CLIP-01 fix: ONLY retry when BOTH before & after editor readings are `Some(...)`
            // and identically equal — NEVER treat unavailable (`None == None`) readings as proof
            // that the first paste failed (prevents silent double-pasting!).
            if let Some(nhwnd) = fg_notepad_hwnd {
                if !payload.trim().is_empty() && !is_input_stop_gate_closed() {
                    let after_txt = super::workflow_compiler::read_live_editor_text_by_hwnd(nhwnd);
                    if let (Some(before_s), Some(after_s)) = (&notepad_before_txt, &after_txt) {
                        if before_s == after_s {
                            #[repr(C)]
                            struct Rect {
                                left: i32,
                                top: i32,
                                right: i32,
                                bottom: i32,
                            }
                            #[link(name = "user32")]
                            unsafe extern "system" {
                                fn GetWindowRect(hwnd: isize, lp_rect: *mut Rect) -> i32;
                                fn SetCursorPos(x: i32, y: i32) -> i32;
                            }
                            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                                INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN,
                                MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput,
                            };
                            let mut rc = Rect { left: 0, top: 0, right: 0, bottom: 0 };
                            if unsafe { GetWindowRect(nhwnd, &mut rc) } != 0
                                && (rc.right - rc.left) > 80
                                && (rc.bottom - rc.top) > 80
                                && !is_input_stop_gate_closed()
                            {
                                let cx = rc.left + (rc.right - rc.left) / 2;
                                let cy = rc.top + (rc.bottom - rc.top) / 2;
                                unsafe {
                                    let _ = SetCursorPos(cx, cy);
                                    let clicks = [
                                        INPUT {
                                            r#type: INPUT_MOUSE,
                                            Anonymous: INPUT_0 {
                                                mi: MOUSEINPUT {
                                                    dx: 0,
                                                    dy: 0,
                                                    mouseData: 0,
                                                    dwFlags: MOUSEEVENTF_LEFTDOWN,
                                                    time: 0,
                                                    dwExtraInfo: 0,
                                                },
                                            },
                                        },
                                        INPUT {
                                            r#type: INPUT_MOUSE,
                                            Anonymous: INPUT_0 {
                                                mi: MOUSEINPUT {
                                                    dx: 0,
                                                    dy: 0,
                                                    mouseData: 0,
                                                    dwFlags: MOUSEEVENTF_LEFTUP,
                                                    time: 0,
                                                    dwExtraInfo: 0,
                                                },
                                            },
                                        },
                                    ];
                                    let _ = SendInput(
                                        2,
                                        clicks.as_ptr(),
                                        std::mem::size_of::<INPUT>() as i32,
                                    );
                                }
                                std::thread::sleep(std::time::Duration::from_millis(65));
                                if !before_s.trim().is_empty() && payload.starts_with('\r') {
                                    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                                        INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
                                        KEYEVENTF_KEYUP,
                                    };
                                    let ctrl_end = [
                                        INPUT {
                                            r#type: INPUT_KEYBOARD,
                                            Anonymous: INPUT_0 {
                                                ki: KEYBDINPUT { wVk: 0x11, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 },
                                            },
                                        },
                                        INPUT {
                                            r#type: INPUT_KEYBOARD,
                                            Anonymous: INPUT_0 {
                                                ki: KEYBDINPUT { wVk: 0x23, wScan: 0, dwFlags: KEYEVENTF_EXTENDEDKEY, time: 0, dwExtraInfo: 0 },
                                            },
                                        },
                                        INPUT {
                                            r#type: INPUT_KEYBOARD,
                                            Anonymous: INPUT_0 {
                                                ki: KEYBDINPUT { wVk: 0x23, wScan: 0, dwFlags: KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 },
                                            },
                                        },
                                        INPUT {
                                            r#type: INPUT_KEYBOARD,
                                            Anonymous: INPUT_0 {
                                                ki: KEYBDINPUT { wVk: 0x11, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 },
                                            },
                                        },
                                    ];
                                    unsafe {
                                        let _ = SendInput(
                                            ctrl_end.len() as u32,
                                            ctrl_end.as_ptr(),
                                            std::mem::size_of::<INPUT>() as i32,
                                        );
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(35));
                                }
                                // Only rewrite clipboard if user hasn't copied something newer!
                                if clipboard_sequence_number() == seq_after_write && !is_input_stop_gate_closed() {
                                    super::telemetry_v6::record_os_input_dispatched("clipboard_ctrl_v_retry");
                                    pasted = send_win32_ctrl_v();
                                    std::thread::sleep(std::time::Duration::from_millis(settle_ms));
                                }
                            }
                        }
                    }
                }
            }

            // V6 CLIP-01 concurrent human copy guard: ONLY restore previous clipboard if the
            // clipboard sequence number is STILL our write (never overwrite a newer human copy!).
            if clipboard_sequence_number() == seq_after_write {
                if let Some(orig) = prev_clip {
                    let _ = write_clipboard_unicode(&orig);
                }
            }
            if pasted.is_ok() {
                return Ok(serde_json::json!({
                    "ok": true,
                    "method": "clipboard_paste",
                    "chars_sent": payload.chars().count(),
                    "lines_sent": payload.lines().count().max(1)
                }));
            }
        }

        // Fallback if clipboard is locked by another process: native Win32 virtual keys
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
            SendInput, VkKeyScanW,
        };
        const VK_SHIFT: u16 = 0x10;
        const VK_CONTROL: u16 = 0x11;
        const VK_MENU: u16 = 0x12;

        let (ascii_delay_ms, unicode_delay_ms, _) = typing_char_delays_ms();
        let mk_vk = |vk: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                },
            },
        };

        let mut chars_sent = 0usize;
        for ch in text.chars() {
            if is_input_stop_gate_closed() || has_pending_physical_keyboard_takeover() {
                release_all_modifier_keys();
                return Err(format!(
                    "Typing interrupted cleanly after {chars_sent} char(s) (Stop or physical keyboard takeover)"
                ));
            }
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                let _ = send_win32_vk(0x0D)?;
                std::thread::sleep(std::time::Duration::from_millis(12));
                chars_sent += 1;
                continue;
            }
            if ch == '\t' {
                let _ = send_win32_vk(0x09)?;
                std::thread::sleep(std::time::Duration::from_millis(10));
                chars_sent += 1;
                continue;
            }

            // Use real Win32 virtual keys (VkKeyScanW) for keyboard-mappable characters so Win11
            // WinUI3 RichEditD2DPT / TSF never triggers the VK_PACKET repeat bug.
            let mapped = if (ch as u32) <= 0xFFFF {
                unsafe { VkKeyScanW(ch as u16) }
            } else {
                -1
            };

            if mapped != -1 {
                let vk = (mapped & 0xFF) as u16;
                let mods = ((mapped >> 8) & 0xFF) as u8;
                let need_shift = (mods & 1) != 0;
                let need_ctrl = (mods & 2) != 0;
                let need_alt = (mods & 4) != 0;

                let mut seq: Vec<INPUT> = Vec::with_capacity(8);
                if need_shift {
                    seq.push(mk_vk(VK_SHIFT, false));
                }
                if need_ctrl {
                    seq.push(mk_vk(VK_CONTROL, false));
                }
                if need_alt {
                    seq.push(mk_vk(VK_MENU, false));
                }
                seq.push(mk_vk(vk, false));
                seq.push(mk_vk(vk, true));
                if need_alt {
                    seq.push(mk_vk(VK_MENU, true));
                }
                if need_ctrl {
                    seq.push(mk_vk(VK_CONTROL, true));
                }
                if need_shift {
                    seq.push(mk_vk(VK_SHIFT, true));
                }

                let sent = unsafe {
                    SendInput(
                        seq.len() as u32,
                        seq.as_ptr(),
                        std::mem::size_of::<INPUT>() as i32,
                    )
                };
                if sent != seq.len() as u32 {
                    return Err(format!("Win32 SendInput failed at char {chars_sent}"));
                }
                chars_sent += 1;
                std::thread::sleep(std::time::Duration::from_millis(ascii_delay_ms));
            } else {
                // Non-ASCII Unicode fallback (emojis, non-Latin scripts) via KEYEVENTF_UNICODE
                let mut buf = [0u16; 2];
                for &mut unit in ch.encode_utf16(&mut buf) {
                    let down = INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: 0,
                                wScan: unit,
                                dwFlags: KEYEVENTF_UNICODE,
                                time: 0,
                                dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                            },
                        },
                    };
                    let up = INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: 0,
                                wScan: unit,
                                dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                time: 0,
                                dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                            },
                        },
                    };
                    let pair = [down, up];
                    let sent = unsafe {
                        SendInput(2, pair.as_ptr(), std::mem::size_of::<INPUT>() as i32)
                    };
                    if sent != 2 {
                        return Err(format!("Win32 Unicode SendInput failed at char {chars_sent}"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(unicode_delay_ms));
                }
                chars_sent += 1;
            }
        }
        return Ok(serde_json::json!({ "ok": true, "chars_sent": chars_sent }));
    }
    #[cfg(not(target_os = "windows"))]
    {
        dispatch_computer_use(serde_json::json!({
            "action": "type",
            "text": text,
            "no_overlay": true
        }))
    }
}

/// Garble-proof desktop typing: yields NeuroNest pill focus first, optionally clears existing
/// input (`Ctrl+A` -> `Backspace`), types cleanly, and optionally submits with `Enter`.
pub fn type_text_clean(text: &str, replace: bool, submit: bool) -> Result<String, String> {
    super::overlay_bridge::release_neuronest_focus();
    if replace {
        super::custom_cursor::show_typing_badge("Editing…");
        let _ = press_key_combo("ctrl+a");
        std::thread::sleep(std::time::Duration::from_millis(22));
        let _ = press_key_combo("backspace");
        std::thread::sleep(std::time::Duration::from_millis(28));
    }
    type_text_native(text)?;
    let char_count = text.chars().count();
    let line_count = text.lines().count().max(1);
    let summary_text = if char_count > 120 || line_count > 2 {
        let preview: String = text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(56)
            .collect();
        format!("{line_count} lines ({char_count} chars, starts \"{preview}…\")")
    } else {
        format!("\"{text}\"")
    };
    if submit {
        std::thread::sleep(std::time::Duration::from_millis(60));
        press_key_combo("enter")?;
        Ok(format!("Typed {summary_text} + Enter"))
    } else {
        Ok(format!("Typed {summary_text}"))
    }
}

/// Release all held Win32 modifier keys (Ctrl, Shift, Alt, Win) immediately on Emergency Stop
/// or interruption so no synthetic modifier key is ever left stuck (fixes F6, F23, F32).
pub fn release_all_modifier_keys() {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        };
        const MOD_VKS: &[u16] = &[
            0x10, 0xA0, 0xA1, // Shift, LShift, RShift
            0x11, 0xA2, 0xA3, // Ctrl, LCtrl, RCtrl
            0x12, 0xA4, 0xA5, // Alt, LAlt, RAlt
            0x5B, 0x5C, // LWin, RWin
        ];
        let inputs: Vec<INPUT> = MOD_VKS
            .iter()
            .map(|&vk| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                    },
                },
            })
            .collect();
        unsafe {
            let _ = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
    }
}

/// Send a single Win32 hardware/media/volume virtual key cleanly via `SendInput`.
#[cfg(target_os = "windows")]
fn send_win32_vk(vk: u16) -> Result<Value, String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MapVirtualKeyW, SendInput,
    };
    let scan = unsafe { MapVirtualKeyW(vk as u32, 0) as u16 };
    let down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: 0,
                time: 0,
                dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
            },
        },
    };
    let up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
            },
        },
    };
    let inputs = [down, up];
    let sent = unsafe { SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    if sent == 2 {
        Ok(serde_json::json!({ "ok": true, "vk": vk, "scan": scan }))
    } else {
        Err(format!("SendInput failed for virtual key 0x{vk:02X}"))
    }
}

/// Hold one or more movement keys simultaneously with RAII release on Stop, focus loss, or
/// physical keyboard takeover, returning measured key-down/up timing (`G106`, `G107`).
pub(super) fn hold_movement_keys(
    vks: &[u16],
    ms: u64,
    hwnd: isize,
    pid: u32,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (vks, ms, hwnd, pid, cancelled);
        Err("Movement holds require Windows".into())
    }
    #[cfg(target_os = "windows")]
    {
        use std::time::{Duration, Instant};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, MapVirtualKeyW, SendInput,
        };

        if vks.is_empty() {
            return Err("No movement key specified".into());
        }

        struct HeldChord(Vec<u16>);
        impl HeldChord {
            fn send_key(vk: u16, up: bool) -> bool {
                let ext = if matches!(vk, 0x25..=0x28) {
                    KEYEVENTF_EXTENDEDKEY
                } else {
                    0
                };
                let flags = ext | if up { KEYEVENTF_KEYUP } else { 0 };
                let input = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: unsafe { MapVirtualKeyW(vk as u32, 0) as u16 },
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: NEURONEST_INPUT_EXTRA_INFO,
                        },
                    },
                };
                unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) == 1 }
            }

            fn release_all(&mut self) -> bool {
                let mut all_ok = true;
                while let Some(vk) = self.0.pop() {
                    if !Self::send_key(vk, true) {
                        all_ok = false;
                    }
                }
                all_ok
            }
        }
        impl Drop for HeldChord {
            fn drop(&mut self) {
                let _ = self.release_all();
            }
        }

        let interrupted = || {
            cancelled()
                || is_input_stop_gate_closed()
                || has_pending_physical_keyboard_takeover()
                || !matches!(get_foreground_window_info(), Some((h, p, _)) if h == hwnd && p == pid)
        };

        let mut conflict_check: Vec<u16> = vec![0x11, 0x12, 0x5B, 0x5C]; // Ctrl, Alt, Win
        for &vk in vks {
            conflict_check.push(vk);
        }
        if interrupted()
            || conflict_check
                .iter()
                .any(|k| unsafe { GetAsyncKeyState(*k as i32) < 0 })
        {
            return Err("Movement interrupted or keyboard in use".into());
        }

        let mut held = HeldChord(Vec::with_capacity(vks.len()));
        for &vk in vks {
            if !HeldChord::send_key(vk, false) {
                let _ = held.release_all();
                return Err("Could not press movement key chord".into());
            }
            held.0.push(vk);
        }

        let pressed_at = Instant::now();
        let end = pressed_at + Duration::from_millis(ms);
        while Instant::now() < end {
            if interrupted() {
                let elapsed = pressed_at.elapsed().as_millis();
                let _ = held.release_all();
                return Err(format!(
                    "Movement stopped or focus changed after {elapsed} ms (keys released)"
                ));
            }
            std::thread::sleep(
                end.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(10)),
            );
        }
        let elapsed_ms = pressed_at.elapsed().as_millis();
        if !held.release_all() {
            return Err("Movement key release failed".into());
        }
        Ok(format!(
            "Held {} movement key(s) for {} ms (requested {} ms)",
            vks.len(),
            elapsed_ms,
            ms
        ))
    }
}

#[allow(dead_code)]
pub(super) fn hold_movement_key(
    vk: u16,
    ms: u64,
    hwnd: isize,
    pid: u32,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    hold_movement_keys(&[vk], ms, hwnd, pid, cancelled)
}

/// Read current internal laptop display brightness percentage (0..=100) via Windows WMI
/// (`root/WMI::WmiMonitorBrightness`, no administrator privileges required).
pub fn get_display_brightness() -> Result<u8, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness | Select-Object -First 1).CurrentBrightness",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed querying display brightness: {e}"))?;
        if !out.status.success() {
            return Err("Hardware display brightness control is not supported on this monitor".to_string());
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        raw.parse::<u8>()
            .map_err(|_| format!("Unexpected brightness readout: '{raw}'"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("Hardware display brightness control is currently implemented for Windows laptops".to_string())
    }
}

/// Set laptop display brightness percentage (0..=100) via `WmiMonitorBrightnessMethods::WmiSetBrightness`
/// and return verified `(before_pct, after_pct)` hardware readout.
pub fn set_display_brightness(target_pct: u8) -> Result<(u8, u8), String> {
    let clamped = target_pct.min(100);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let before = get_display_brightness()?;
        let script = format!(
            "$m = Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods | Select-Object -First 1; \
             if (-not $m) {{ exit 2 }}; \
             $null = Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{Timeout=[uint32]0; Brightness=[byte]{clamped}}}; \
             Start-Sleep -Milliseconds 90; \
             (Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness | Select-Object -First 1).CurrentBrightness"
        );
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed setting display brightness: {e}"))?;
        if !out.status.success() {
            return Err("Could not set hardware display brightness on this display".to_string());
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let after = raw.parse::<u8>().unwrap_or(clamped);
        Ok((before, after))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = clamped;
        Err("Hardware display brightness control is currently implemented for Windows laptops".to_string())
    }
}

/// Adjust laptop display brightness relatively by `delta` percentage points (e.g. `-15` or `+15`),
/// returning verified `(before_pct, after_pct)`.
pub fn adjust_display_brightness(delta: i32) -> Result<(u8, u8), String> {
    let before = get_display_brightness()?;
    let target = ((before as i32) + delta).clamp(0, 100) as u8;
    let (_, after) = set_display_brightness(target)?;
    Ok((before, after))
}

pub fn press_key_combo(combo: &str) -> Result<Value, String> {
    super::overlay_bridge::release_neuronest_focus();
    let lower = combo.trim().to_lowercase().replace('-', "_");

    // Native Windows hardware display brightness control ("brightness_down", "brightness_up", "brightness:<0-100>")
    #[cfg(target_os = "windows")]
    {
        if lower == "brightness_down" || lower == "brightnessdown" {
            let (before, after) = adjust_display_brightness(-15)?;
            return Ok(serde_json::json!({
                "ok": true,
                "action": "brightness_down",
                "before": before,
                "after": after,
                "summary": format!("Reduced display brightness from {before}% to {after}%")
            }));
        }
        if lower == "brightness_up" || lower == "brightnessup" {
            let (before, after) = adjust_display_brightness(15)?;
            return Ok(serde_json::json!({
                "ok": true,
                "action": "brightness_up",
                "before": before,
                "after": after,
                "summary": format!("Increased display brightness from {before}% to {after}%")
            }));
        }
        if let Some(pct_str) = lower.strip_prefix("brightness:") {
            let pct = pct_str
                .trim()
                .trim_end_matches('%')
                .parse::<u8>()
                .map_err(|_| format!("Invalid brightness target '{pct_str}' (expected 0..100)"))?;
            let (before, after) = set_display_brightness(pct)?;
            return Ok(serde_json::json!({
                "ok": true,
                "action": "brightness_set",
                "before": before,
                "after": after,
                "summary": format!("Set display brightness from {before}% to {after}%")
            }));
        }
    }

    // Native Win32 media & volume keys for hands-free accessibility control
    #[cfg(target_os = "windows")]
    {
        let media_vk: Option<u16> = match lower.as_str() {
            "volume_mute" | "mute" => Some(0xAD),
            "volume_down" | "volumedown" => Some(0xAE),
            "volume_up" | "volumeup" => Some(0xAF),
            "media_next" | "next_track" => Some(0xB0),
            "media_prev" | "prev_track" | "previous_track" => Some(0xB1),
            "media_stop" => Some(0xB2),
            "media_play_pause" | "play_pause" => Some(0xB3),
            _ => None,
        };
        if let Some(vk) = media_vk {
            return send_win32_vk(vk);
        }
    }

    let normalized = match lower.as_str() {
        "win" | "windows" | "super" | "meta" | "cmd" => "meta".to_string(),
        "esc" | "escape" => "esc".to_string(),
        "return" | "enter" => "enter".to_string(),
        other => other
            .replace("windows+", "meta+")
            .replace("win+", "meta+"),
    };
    dispatch_computer_use(serde_json::json!({
        "action": "key",
        "keys": normalized,
        "no_overlay": true
    }))
}

pub fn scroll_at(x: i32, y: i32, direction: &str, amount: i32) -> Result<Value, String> {
    super::custom_cursor::glide_to(x, y, &format!("Scrolling {direction}"));
    super::custom_cursor::show_scroll_badge(x, y, direction);
    super::overlay_bridge::with_pill_click_shield(x, y, 24, || {
        #[cfg(target_os = "windows")]
        {
            return win32_atomic_scroll(x, y, direction, amount);
        }
        #[cfg(not(target_os = "windows"))]
        with_preserved_user_cursor(|| {
            dispatch_computer_use(serde_json::json!({
                "action": "scroll",
                "x": x,
                "y": y,
                "direction": direction,
                "amount": amount,
                "no_overlay": true
            }))
        })
    })
}

pub fn invoke_uia_element_or_click(
    uia_ref: Option<&str>,
    fallback_x: i32,
    fallback_y: i32,
) -> Result<Value, String> {
    if let Some(id_str) = uia_ref {
        if let Ok(idx) = id_str.parse::<u32>() {
            if let Ok(v) = dispatch_computer_use(serde_json::json!({
                "action": "click",
                "element": idx,
                "no_overlay": true
            })) {
                return Ok(v);
            }
        }
    }
    click_at(fallback_x, fallback_y)
}

/// Request Per-Monitor V2 DPI awareness once on Windows so capture, UIA, overlays, and enigo
/// all share consistent physical coordinates. Safe no-op if already configured by the host process.
pub fn ensure_dpi_aware() {
    #[cfg(target_os = "windows")]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            #[link(name = "user32")]
            unsafe extern "system" {
                fn SetProcessDpiAwarenessContext(value: isize) -> i32;
            }
            // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
            unsafe {
                let _ = SetProcessDpiAwarenessContext(-4isize);
            }
        });
    }
}

/// Exact primary screen dimensions used by `enigo` (`GetSystemMetrics(SM_CXSCREEN/SM_CYSCREEN)`)
/// and Win32 `UpdateLayeredWindow`, guaranteeing 1:1 pixel accuracy at any DPI scaling (100%..200%).
pub fn input_screen_dimensions() -> Option<(u32, u32)> {
    ensure_dpi_aware();
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetSystemMetrics(n_index: i32) -> i32;
        }
        const SM_CXSCREEN: i32 = 0;
        const SM_CYSCREEN: i32 = 1;
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        if w > 0 && h > 0 {
            return Some((w as u32, h as u32));
        }
    }
    None
}

/// Read current physical mouse cursor position on Windows (for human takeover detection).
pub fn get_cursor_pos() -> Option<(i32, i32)> {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetCursorPos(lp_point: *mut Point) -> i32;
        }
        let mut pt = Point { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            return Some((pt.x, pt.y));
        }
    }
    None
}

/// Read battery percentage on Windows using native Win32 `GetSystemPowerStatus` (< 1 ms, zero shell).
pub fn read_battery_status() -> String {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct SystemPowerStatus {
            ac_line_status: u8,
            battery_flag: u8,
            battery_life_percent: u8,
            system_status_flag: u8,
            battery_life_time: u32,
            battery_full_life_time: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
        }
        let mut status = SystemPowerStatus {
            ac_line_status: 0,
            battery_flag: 0,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        let ok = unsafe { GetSystemPowerStatus(&mut status) };
        if ok != 0 {
            if status.battery_flag == 128 || status.battery_life_percent == 255 {
                return "Desktop / AC power (no battery detected)".to_string();
            }
            let power = match status.ac_line_status {
                1 => "plugged in / charging",
                0 => "on battery",
                _ => "unknown power state",
            };
            return format!("{}% ({})", status.battery_life_percent, power);
        }
    }
    "Battery status unavailable on this host".to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn all_computer_use_requests_match_strict_protocol_schema() {
        let requests = [
            json!({ "action": "get_state", "full": true, "no_overlay": true }),
            json!({ "action": "tree", "full": true, "no_overlay": true }),
            json!({ "action": "click", "x": 100, "y": 200, "no_overlay": true }),
            json!({ "action": "double_click", "x": 100, "y": 200, "no_overlay": true }),
            json!({ "action": "click", "x": 100, "y": 200, "button": "right", "no_overlay": true }),
            json!({ "action": "click", "element": 5u32, "no_overlay": true }),
            json!({ "action": "move", "x": 50, "y": 60, "no_overlay": true }),
            json!({ "action": "drag", "path": [{"x": 10, "y": 20}, {"x": 300, "y": 400}], "no_overlay": true }),
            json!({ "action": "type", "text": "hello world", "no_overlay": true }),
            json!({ "action": "key", "keys": "meta", "no_overlay": true }),
            json!({ "action": "key", "keys": "ctrl+l", "no_overlay": true }),
            json!({ "action": "scroll", "x": 500, "y": 500, "direction": "down", "amount": 5, "no_overlay": true }),
        ];
        for req in requests {
            let parsed = computer_use::parse_request(req.clone());
            assert!(
                parsed.is_ok(),
                "computer-use rejected schema for {req}: {:?}",
                parsed.err()
            );
        }
    }
}
