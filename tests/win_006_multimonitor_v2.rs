//! Separately versioned real multi-monitor test for WIN-006 (V2).
//!
//! Addresses the V2 audit finding on `tests/skydive_seed_93_live_runner.rs`:
//! - Preserves the original V1 93-trial manifest, checksums, and test runner intact.
//! - NEVER marks a multi-monitor task as PASSED merely because `monitor_count >= 2`.
//! - Enumerates real Win32 display monitors (`EnumDisplayMonitors` + `GetMonitorInfoW`).
//! - On a 1-monitor host, records an explicit `BLOCKED` prerequisite (`single_monitor_hardware`).
//! - On a >= 2-monitor host, requires verifying an actual target window rectangle resides on a
//!   non-primary display monitor (`MONITORINFOF_PRIMARY == 0`) AND verifying actual observed text
//!   before reporting success.

use serde_json::json;

#[derive(Debug, Clone)]
struct PhysicalMonitor {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    is_primary: bool,
}

impl PhysicalMonitor {
    fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

#[cfg(target_os = "windows")]
fn enumerate_physical_monitors() -> Vec<PhysicalMonitor> {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    type HMonitor = isize;
    type Hdc = isize;
    type LParam = isize;

    const MONITORINFOF_PRIMARY: u32 = 1;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplayMonitors(
            hdc: Hdc,
            lprc_clip: *const Rect,
            lpfn_enum: unsafe extern "system" fn(HMonitor, Hdc, *mut Rect, LParam) -> i32,
            dw_data: LParam,
        ) -> i32;
        fn GetMonitorInfoW(hmonitor: HMonitor, lpmi: *mut MonitorInfo) -> i32;
    }

    unsafe extern "system" fn callback(
        hmon: HMonitor,
        _hdc: Hdc,
        _rect: *mut Rect,
        data: LParam,
    ) -> i32 {
        let out = unsafe { &mut *(data as *mut Vec<PhysicalMonitor>) };
        let mut info = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: Rect::default(),
            rc_work: Rect::default(),
            dw_flags: 0,
        };
        if unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
            out.push(PhysicalMonitor {
                left: info.rc_monitor.left,
                top: info.rc_monitor.top,
                right: info.rc_monitor.right,
                bottom: info.rc_monitor.bottom,
                is_primary: (info.dw_flags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        1
    }

    let mut monitors: Vec<PhysicalMonitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            0,
            std::ptr::null(),
            callback,
            (&mut monitors as *mut Vec<PhysicalMonitor>) as LParam,
        );
    }
    monitors
}

#[cfg(not(target_os = "windows"))]
fn enumerate_physical_monitors() -> Vec<PhysicalMonitor> {
    Vec::new()
}

/// Evaluate whether a real observed window center `(cx, cy)` and real observed text satisfy
/// the secondary-monitor DPI test — NEVER passes on monitor count alone!
fn evaluate_secondary_monitor_observation(
    monitors: &[PhysicalMonitor],
    observed_window_center: Option<(i32, i32)>,
    observed_text: Option<&str>,
    expected_text: &str,
) -> (&'static str, String) {
    let secondary_monitors: Vec<&PhysicalMonitor> =
        monitors.iter().filter(|m| !m.is_primary).collect();
    if monitors.len() < 2 || secondary_monitors.is_empty() {
        return (
            "BLOCKED",
            format!(
                "unmet_prerequisite: single_monitor_hardware (connected_monitors={})",
                monitors.len()
            ),
        );
    }
    let Some((cx, cy)) = observed_window_center else {
        return (
            "FAIL",
            "secondary monitor present, but no real target window bounds were observed".into(),
        );
    };
    let on_secondary = secondary_monitors.iter().any(|m| m.contains_point(cx, cy));
    if !on_secondary {
        return (
            "FAIL",
            format!(
                "target window center ({cx},{cy}) is NOT on any secondary physical monitor"
            ),
        );
    }
    let Some(text) = observed_text else {
        return (
            "FAIL",
            "target window is on secondary monitor, but no text content was independently observed"
                .into(),
        );
    };
    if text.contains(expected_text) {
        (
            "PASS",
            format!("verified window center ({cx},{cy}) on secondary monitor with observed text"),
        )
    } else {
        (
            "FAIL",
            format!("observed text did not contain expected '{expected_text}'"),
        )
    }
}

#[test]
fn win_006_v2_never_passes_on_monitor_count_alone() {
    let dual = vec![
        PhysicalMonitor {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
            is_primary: true,
        },
        PhysicalMonitor {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
            is_primary: false,
        },
    ];
    // Even when 2 monitors exist, missing real window/text evidence MUST FAIL (never fake PASS!)
    let (status_no_obs, _) = evaluate_secondary_monitor_observation(&dual, None, None, "DPI test");
    assert_eq!(status_no_obs, "FAIL");

    // Window still on primary monitor MUST FAIL
    let (status_primary, _) =
        evaluate_secondary_monitor_observation(&dual, Some((500, 500)), Some("DPI test"), "DPI test");
    assert_eq!(status_primary, "FAIL");

    // Window on secondary monitor with wrong text MUST FAIL
    let (status_wrong_text, _) = evaluate_secondary_monitor_observation(
        &dual,
        Some((2400, 400)),
        Some("something else"),
        "DPI test",
    );
    assert_eq!(status_wrong_text, "FAIL");

    // Window genuinely observed on secondary monitor with matching text PASSES
    let (status_ok, _) = evaluate_secondary_monitor_observation(
        &dual,
        Some((2400, 400)),
        Some("DPI test"),
        "DPI test",
    );
    assert_eq!(status_ok, "PASS");
}

#[test]
fn win_006_v2_live_host_monitor_check() {
    let monitors = enumerate_physical_monitors();
    let (status, reason) = evaluate_secondary_monitor_observation(&monitors, None, None, "DPI test");
    let evidence = json!({
        "test_id": "WIN-006-V2",
        "connected_monitors": monitors.len(),
        "primary_count": monitors.iter().filter(|m| m.is_primary).count(),
        "secondary_count": monitors.iter().filter(|m| !m.is_primary).count(),
        "status": status,
        "reason": reason,
    });
    println!("WIN-006-V2 evidence: {evidence}");

    if monitors.len() < 2 {
        assert_eq!(status, "BLOCKED");
    } else {
        // Without a live execution placing a window on the secondary monitor, must NEVER fake PASS
        assert_eq!(status, "FAIL");
    }
}
