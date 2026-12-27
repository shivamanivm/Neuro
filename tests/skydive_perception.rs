#![cfg(windows)]

use deskdive::neuronest::{automation::get_foreground_window_info, vision::observe_screen};

#[test]
#[ignore = "requires the visible benchmark fixture and a report path"]
fn measure_visual_perception() {
    let title = std::env::var("NEURO_CAPTURE_FIXTURE_TITLE").expect("fixture title");
    let report = std::env::var_os("NEURO_CAPTURE_REPORT").expect("JSON report path");
    let mut samples = Vec::new();
    for _ in 0..12 {
        let (_, _, foreground) = get_foreground_window_info().expect("visible fixture");
        assert_eq!(foreground, title, "fixture lost focus before capture");
        let start = std::time::Instant::now();
        let observation = observe_screen(704).expect("fixture observation");
        assert_eq!(observation.active_window_title, title, "fixture changed during capture");
        samples.push(serde_json::json!({
            "capture": observation.timings,
            "total_us": start.elapsed().as_micros() as u64,
        }));
    }
    let body = serde_json::json!({
        "schema_version": 1,
        "workload": "windows_visual_fixture",
        "samples": samples,
    });
    std::fs::write(report, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
}
