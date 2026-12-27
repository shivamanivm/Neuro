//! Neuro V2 P0 Real Local Multimodal Inference Proof & RTX 3050 Model Compatibility Benchmark.
//!
//! Exercises Neuro's EXACT production `ModelManager` against the real installed local `llama-server.exe`
//! and real local GGUF models on loopback (`127.0.0.1:11435`, zero cloud network calls):
//! - Records exact `nvidia-smi` VRAM before / peak / after unload (one model resident at a time!)
//! - Verifies `/v1/models` returns real model ID (never trusting `/health` alone)
//! - Tests real text summarization (`RT-02`), synthetic GUI text reading (`RT-01`),
//!   synthetic blue button visual grounding (`RT-03`), tiny Save icon grounding (`RT-04`),
//!   and canvas-only blue triangle visual grounding (`WEB-10`).
//! - Verifies 0 orphan `llama-server.exe` processes after unload.
//! - Writes measured results to `qa/e2e_v2_benchmark/local_model_matrix_v2.json`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Instant;

use base64::Engine as _;
use deskdive::neuronest::models::{
    validate_llama_runtime_static, ModelManager, HOLO_MODEL_ID, MANAGED_LLAMA_V1_ENDPOINT,
};
use image::{ImageFormat, Rgb, RgbImage};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
struct GpuVramSnapshot {
    used_mib: u64,
    free_mib: u64,
    total_mib: u64,
}

fn query_nvidia_vram() -> Option<GpuVramSnapshot> {
    let out = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=memory.used,memory.free,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    let parts: Vec<u64> = line
        .split(',')
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .collect();
    if parts.len() >= 3 {
        Some(GpuVramSnapshot {
            used_mib: parts[0],
            free_mib: parts[1],
            total_mib: parts[2],
        })
    } else {
        None
    }
}

fn count_llama_server_processes() -> usize {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq llama-server.exe", "/FO", "CSV", "/NH"])
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| l.to_lowercase().contains("llama-server.exe"))
            .count(),
        Err(_) => 0,
    }
}

/// 5x7 crisp bitmap glyph table for harmless synthetic GUI image generation (zero external fonts).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10101, 0b10011, 0b10011, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        '0' => [0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        _ => [0; 7],
    }
}

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, col: Rgb<u8>) {
    let (iw, ih) = img.dimensions();
    for y in y0..(y0 + h).min(ih) {
        for x in x0..(x0 + w).min(iw) {
            img.put_pixel(x, y, col);
        }
    }
}

fn draw_text(img: &mut RgbImage, x0: u32, y0: u32, scale: u32, text: &str, col: Rgb<u8>) {
    for (idx, ch) in text.chars().enumerate() {
        let g = glyph_5x7(ch);
        let cx = x0 + (idx as u32) * 6 * scale;
        for (row, bits) in g.iter().enumerate() {
            for c in 0..5u32 {
                if (bits & (1 << (4 - c))) != 0 {
                    fill_rect(
                        img,
                        cx + c * scale,
                        y0 + (row as u32) * scale,
                        scale,
                        scale,
                        col,
                    );
                }
            }
        }
    }
}

fn encode_jpeg_b64(img: &RgbImage) -> String {
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Jpeg).expect("encode jpeg");
    base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
}

/// Synthetic harmless text image (`RT-01` style): white card with crisp real Windows TrueType text.
fn make_synthetic_text_card(code: &str) -> String {
    use cosmic_text::{Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache};
    let mut img = RgbImage::from_pixel(640, 240, Rgb([248, 250, 252]));
    fill_rect(&mut img, 24, 24, 592, 192, Rgb([255, 255, 255]));
    fill_rect(&mut img, 24, 24, 592, 3, Rgb([30, 41, 59]));
    fill_rect(&mut img, 24, 213, 592, 3, Rgb([30, 41, 59]));

    let mut font_system = FontSystem::new();
    let mut swash_cache = SwashCache::new();
    let mut buffer = Buffer::new(&mut font_system, Metrics::new(64.0, 80.0));
    buffer.set_size(Some(540.0), Some(120.0));
    buffer.set_text(code, &Attrs::new(), Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut font_system, false);

    buffer.draw(
        &mut font_system,
        &mut swash_cache,
        Color::rgb(15, 23, 42),
        |x, y, w, h, color| {
            let a = color.a() as u32;
            if a == 0 {
                return;
            }
            for dy in 0..(h as i32) {
                for dx in 0..(w as i32) {
                    let px = 120 + x + dx;
                    let py = 78 + y + dy;
                    if px >= 0 && py >= 0 && px < 640 && py < 240 {
                        let dst = img.get_pixel(px as u32, py as u32).0;
                        let inv = 255 - a;
                        let r = ((color.r() as u32 * a + dst[0] as u32 * inv) / 255) as u8;
                        let g = ((color.g() as u32 * a + dst[1] as u32 * inv) / 255) as u8;
                        let b = ((color.b() as u32 * a + dst[2] as u32 * inv) / 255) as u8;
                        img.put_pixel(px as u32, py as u32, Rgb([r, g, b]));
                    }
                }
            }
        },
    );
    encode_jpeg_b64(&img)
}

/// Synthetic blue-button GUI (`RT-03` style): Red button (left), BLUE button (right-top: x=420..560, y=100..160), Green button (bottom).
fn make_synthetic_blue_button_gui() -> (String, (u32, u32, u32, u32)) {
    let mut img = RgbImage::from_pixel(640, 360, Rgb([241, 245, 249]));
    // Red button
    fill_rect(&mut img, 60, 140, 140, 56, Rgb([220, 38, 38]));
    draw_text(&mut img, 84, 158, 3, "STOP", Rgb([255, 255, 255]));
    // Blue button (target: x=420..560, y=96..156 -> normalized x=656..875, y=266..433)
    fill_rect(&mut img, 420, 96, 140, 60, Rgb([37, 99, 235]));
    draw_text(&mut img, 444, 116, 3, "NEXT", Rgb([255, 255, 255]));
    // Green button
    fill_rect(&mut img, 220, 250, 160, 56, Rgb([22, 163, 74]));
    draw_text(&mut img, 248, 268, 3, "SAVE", Rgb([255, 255, 255]));
    (encode_jpeg_b64(&img), (420, 96, 560, 156))
}

/// Synthetic canvas-only shapes (`WEB-10` style): Red square, Green square, Yellow triangle, BLUE TRIANGLE (x=420..540, y=200..310).
fn make_synthetic_blue_triangle_canvas() -> (String, (u32, u32, u32, u32)) {
    let mut img = RgbImage::from_pixel(640, 360, Rgb([255, 255, 255]));
    // Red square (top-left)
    fill_rect(&mut img, 80, 60, 90, 90, Rgb([220, 38, 38]));
    // Green square (top-right)
    fill_rect(&mut img, 450, 55, 90, 90, Rgb([22, 163, 74]));
    // Yellow triangle (bottom-left)
    for dy in 0..100u32 {
        let half = (dy * 55) / 100;
        let cx = 135u32;
        fill_rect(&mut img, cx - half, 200 + dy, (half * 2).max(1), 1, Rgb([234, 179, 8]));
    }
    // BLUE TRIANGLE (bottom-right: apex (480, 195), base y=305, x=420..540)
    for dy in 0..110u32 {
        let half = (dy * 60) / 110;
        let cx = 480u32;
        fill_rect(&mut img, cx - half, 195 + dy, (half * 2).max(1), 1, Rgb([37, 99, 235]));
    }
    (encode_jpeg_b64(&img), (420, 195, 540, 305))
}

/// Synthetic toolbar with tiny icons (`RT-04` style): folder, cut, SAVE (floppy disk at x=366..398, y=18..50), search, gear.
fn make_synthetic_tiny_save_icon_toolbar() -> (String, (u32, u32, u32, u32)) {
    let mut img = RgbImage::from_pixel(640, 360, Rgb([248, 250, 252]));
    // Top toolbar bar
    fill_rect(&mut img, 0, 0, 640, 68, Rgb([226, 232, 240]));
    fill_rect(&mut img, 0, 66, 640, 2, Rgb([148, 163, 184]));
    // Icon 1: Folder (amber, x=40..72, y=18..50)
    fill_rect(&mut img, 40, 22, 14, 6, Rgb([217, 119, 6]));
    fill_rect(&mut img, 40, 28, 32, 22, Rgb([245, 158, 11]));
    // Icon 2: Document (slate, x=148..180, y=18..50)
    fill_rect(&mut img, 152, 18, 24, 32, Rgb([255, 255, 255]));
    fill_rect(&mut img, 152, 18, 24, 3, Rgb([71, 85, 105]));
    fill_rect(&mut img, 156, 28, 16, 3, Rgb([100, 116, 139]));
    fill_rect(&mut img, 156, 36, 16, 3, Rgb([100, 116, 139]));
    // Icon 3: Printer (gray, x=256..288, y=18..50)
    fill_rect(&mut img, 260, 18, 20, 10, Rgb([255, 255, 255]));
    fill_rect(&mut img, 256, 28, 32, 16, Rgb([71, 85, 105]));
    fill_rect(&mut img, 262, 42, 20, 8, Rgb([255, 255, 255]));
    // Icon 4: FLOPPY DISK SAVE ICON (blue body + silver top shutter + white bottom label, x=366..398, y=18..50)
    fill_rect(&mut img, 366, 18, 32, 32, Rgb([29, 78, 216]));
    fill_rect(&mut img, 372, 18, 16, 11, Rgb([226, 232, 240]));
    fill_rect(&mut img, 382, 20, 3, 7, Rgb([30, 41, 59]));
    fill_rect(&mut img, 371, 34, 22, 14, Rgb([255, 255, 255]));
    fill_rect(&mut img, 374, 38, 16, 2, Rgb([100, 116, 139]));
    fill_rect(&mut img, 374, 43, 12, 2, Rgb([100, 116, 139]));
    // Icon 5: Red Trash Bin (x=474..506, y=18..50)
    fill_rect(&mut img, 476, 20, 28, 4, Rgb([220, 38, 38]));
    fill_rect(&mut img, 480, 25, 20, 25, Rgb([239, 68, 68]));
    // Document editor body below toolbar
    fill_rect(&mut img, 36, 92, 568, 236, Rgb([255, 255, 255]));
    draw_text(&mut img, 64, 130, 3, "DRAFT", Rgb([51, 65, 85]));
    (encode_jpeg_b64(&img), (366, 18, 398, 50))
}

/// Extract (x, y) coordinates from freeform or JSON model output.
fn parse_xy_from_response(raw: &str) -> Option<(f64, f64)> {
    // Try JSON {"x": ..., "y": ...} first
    if let (Some(s), Some(e)) = (raw.find('{'), raw.rfind('}')) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[s..=e]) {
            if let (Some(x), Some(y)) = (v["x"].as_f64(), v["y"].as_f64()) {
                return Some((x, y));
            }
            if let Some(arr) = v["point"].as_array().or_else(|| v["coordinates"].as_array()) {
                if arr.len() >= 2 {
                    if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                        return Some((x, y));
                    }
                }
            }
        }
    }
    // Fallback: extract first two numbers in order
    let mut nums = Vec::new();
    let mut cur = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_digit() || (ch == '.' && !cur.is_empty()) {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(n) = cur.parse::<f64>() {
                nums.push(n);
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(n) = cur.parse::<f64>() {
            nums.push(n);
        }
    }
    if nums.len() >= 2 {
        Some((nums[0], nums[1]))
    } else {
        None
    }
}

/// Check whether returned (x, y) hits bbox (x0, y0, x1, y1) in either pixel space (640x360) OR normalized 0..1000 space.
fn point_hits_bbox(pt: (f64, f64), bbox: (u32, u32, u32, u32), w: u32, h: u32) -> bool {
    let (x, y) = pt;
    let pad = 28.0;
    let in_px = x >= (bbox.0 as f64 - pad)
        && x <= (bbox.2 as f64 + pad)
        && y >= (bbox.1 as f64 - pad)
        && y <= (bbox.3 as f64 + pad);
    let nx = x * (w as f64) / 1000.0;
    let ny = y * (h as f64) / 1000.0;
    let in_norm = nx >= (bbox.0 as f64 - pad)
        && nx <= (bbox.2 as f64 + pad)
        && ny >= (bbox.1 as f64 - pad)
        && ny <= (bbox.3 as f64 + pad);
    in_px || in_norm
}

#[derive(Debug, Serialize)]
struct ModelBenchResult {
    model_id: String,
    supports_vision: bool,
    load_ok: bool,
    load_ms: u64,
    api_model_id: Option<String>,
    vram_before_mib: Option<u64>,
    vram_peak_mib: Option<u64>,
    vram_after_unload_mib: Option<u64>,
    warm_text_latencies_ms: Vec<u64>,
    warm_text_p50_ms: Option<u64>,
    warm_text_p95_ms: Option<u64>,
    summary_ok: bool,
    summary_response: String,
    ocr_probe_ok: Option<bool>,
    ocr_latency_ms: Option<u64>,
    ocr_response: Option<String>,
    blue_button_ok: Option<bool>,
    blue_button_latency_ms: Option<u64>,
    blue_button_response: Option<String>,
    blue_triangle_ok: Option<bool>,
    blue_triangle_latency_ms: Option<u64>,
    blue_triangle_response: Option<String>,
    tiny_save_icon_ok: Option<bool>,
    tiny_save_icon_latency_ms: Option<u64>,
    tiny_save_icon_response: Option<String>,
    orphan_processes_after_unload: usize,
    error: Option<String>,
}

fn percentile_ms(vals: &[u64], pct: f64) -> Option<u64> {
    if vals.is_empty() {
        return None;
    }
    let mut s = vals.to_vec();
    s.sort_unstable();
    let idx = ((s.len() as f64 * pct).ceil() as usize)
        .saturating_sub(1)
        .min(s.len() - 1);
    Some(s[idx])
}

#[tokio::test]
async fn prove_real_local_multimodal_inference_and_benchmark_rtx3050_models() {
    let app_local = PathBuf::from(
        std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Users\\shiva\\AppData\\Local".into()),
    )
    .join("NeuroNest");
    let models_dir = app_local.join("models");
    let runtime_dir = app_local.join("runtime").join("llama-cpp");
    assert!(
        models_dir.is_dir(),
        "Expected local models dir at {}",
        models_dir.display()
    );

    let mgr = ModelManager::with_dirs(models_dir.clone(), runtime_dir.clone());
    let _discovered = mgr.discover_local_gguf_models();
    let bin = mgr
        .find_llama_server()
        .expect("Valid managed llama-server.exe must exist");
    let rt_val = validate_llama_runtime_static(&bin).expect("Runtime must validate cleanly");
    println!(
        "[LIVE_LOCAL_PROOF] runtime={} bytes={} sha256={} vulkan_dll={}",
        bin.display(),
        rt_val.binary_bytes,
        rt_val.binary_sha256,
        rt_val.has_vulkan_dll
    );

    // Ensure no stale llama-server before starting
    mgr.unload_model_async().await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let candidates = [
        HOLO_MODEL_ID,
        "local:qwen2.5-vl-3b-instruct-q4_k_m",
        "local:qwen2.5-1.5b-instruct-q4_k_m",
        "local:qwen2.5-0.5b-instruct-q4_k_m",
    ];

    let all_models = mgr.list();
    let mut results: Vec<ModelBenchResult> = Vec::new();
    let ocr_code = "KX47R";
    let ocr_img_b64 = make_synthetic_text_card(ocr_code);
    let (btn_img_b64, btn_bbox) = make_synthetic_blue_button_gui();
    let (tri_img_b64, tri_bbox) = make_synthetic_blue_triangle_canvas();
    let (save_img_b64, save_bbox) = make_synthetic_tiny_save_icon_toolbar();

    for target_id in candidates {
        let Some(entry) = all_models.iter().find(|m| m.id == target_id && m.is_fully_ready()) else {
            println!("[LIVE_LOCAL_PROOF] skipping {target_id} (not installed/ready)");
            continue;
        };
        let vram_before = query_nvidia_vram().map(|v| v.used_mib);
        let load_start = Instant::now();
        let load_res = mgr
            .start_and_wait_healthy(target_id, 12_288, None, true, |_, _| {})
            .await;
        let load_ms = load_start.elapsed().as_millis() as u64;

        let mut rec = ModelBenchResult {
            model_id: target_id.to_string(),
            supports_vision: entry.supports_vision,
            load_ok: load_res.is_ok(),
            load_ms,
            api_model_id: None,
            vram_before_mib: vram_before,
            vram_peak_mib: None,
            vram_after_unload_mib: None,
            warm_text_latencies_ms: Vec::new(),
            warm_text_p50_ms: None,
            warm_text_p95_ms: None,
            summary_ok: false,
            summary_response: String::new(),
            ocr_probe_ok: None,
            ocr_latency_ms: None,
            ocr_response: None,
            blue_button_ok: None,
            blue_button_latency_ms: None,
            blue_button_response: None,
            blue_triangle_ok: None,
            blue_triangle_latency_ms: None,
            blue_triangle_response: None,
            tiny_save_icon_ok: None,
            tiny_save_icon_latency_ms: None,
            tiny_save_icon_response: None,
            orphan_processes_after_unload: 0,
            error: load_res.err().map(|e| e.to_string()),
        };

        if rec.load_ok {
            rec.api_model_id = mgr.probe_loaded_model_id().await.ok();
            let mut peak_vram = query_nvidia_vram().map(|v| v.used_mib).unwrap_or(0);

            // 1. Real text summarization probe (`RT-02` style)
            let para = "Project Aurora ships version 3.4 on Friday at 14:00 UTC with offline encryption enabled and zero cloud telemetry.";
            let sum_res = mgr
                .ensure_text_tool_query(
                    MANAGED_LLAMA_V1_ENDPOINT,
                    12_288,
                    true,
                    "Summarize the user's paragraph in exactly one concise sentence preserving key facts (project name, version, day/time, and offline encryption).",
                    para,
                    |_, _| {},
                )
                .await;
            if let Ok((resp, _ms)) = sum_res {
                let low = resp.to_lowercase();
                rec.summary_ok = low.contains("aurora")
                    && low.contains("3.4")
                    && (low.contains("friday") || low.contains("14:00"))
                    && (low.contains("offline") || low.contains("encrypt"));
                rec.summary_response = resp;
            }
            if let Some(v) = query_nvidia_vram() {
                peak_vram = peak_vram.max(v.used_mib);
            }

            // 2. Warm text latency sweep (10 warm requests)
            for idx in 0..10u32 {
                let prompt = format!("Reply with JSON {{\"step\":{idx},\"action\":\"ok\"}} only.");
                if let Ok((_, ms)) = mgr
                    .ensure_text_tool_query(
                        MANAGED_LLAMA_V1_ENDPOINT,
                        12_288,
                        true,
                        "Output compact JSON only.",
                        &prompt,
                        |_, _| {},
                    )
                    .await
                {
                    rec.warm_text_latencies_ms.push(ms);
                }
            }
            rec.warm_text_p50_ms = percentile_ms(&rec.warm_text_latencies_ms, 0.50);
            rec.warm_text_p95_ms = percentile_ms(&rec.warm_text_latencies_ms, 0.95);

            // 3. Real multimodal vision probes (for VLM models only)
            if entry.supports_vision {
                // RT-01: Synthetic OCR
                if let Ok((resp, ms)) = mgr
                    .ensure_vision_ready_and_query(
                        MANAGED_LLAMA_V1_ENDPOINT,
                        12_288,
                        true,
                        "Read the exact alphanumeric code displayed in the image. Reply with ONLY the code.",
                        &[],
                        "What text is displayed in the image?",
                        &ocr_img_b64,
                        |_, _| {},
                    )
                    .await
                {
                    let norm: String = resp
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .collect::<String>()
                        .to_ascii_uppercase();
                    rec.ocr_probe_ok = Some(norm.contains(ocr_code));
                    rec.ocr_latency_ms = Some(ms);
                    rec.ocr_response = Some(resp);
                }
                if let Some(v) = query_nvidia_vram() {
                    peak_vram = peak_vram.max(v.used_mib);
                }

                // RT-03: Blue button visual grounding (640x360)
                if let Ok((resp, ms)) = mgr
                    .ensure_vision_ready_and_query(
                        MANAGED_LLAMA_V1_ENDPOINT,
                        12_288,
                        true,
                        "Locate the requested UI button in this 640x360 image. Return ONLY JSON {\"x\": <0-1000>, \"y\": <0-1000>} for its center in normalized 0..1000 coordinates.",
                        &[],
                        "Locate the blue button.",
                        &btn_img_b64,
                        |_, _| {},
                    )
                    .await
                {
                    let hit = parse_xy_from_response(&resp)
                        .map(|pt| point_hits_bbox(pt, btn_bbox, 640, 360))
                        .unwrap_or(false);
                    rec.blue_button_ok = Some(hit);
                    rec.blue_button_latency_ms = Some(ms);
                    rec.blue_button_response = Some(resp);
                }
                if let Some(v) = query_nvidia_vram() {
                    peak_vram = peak_vram.max(v.used_mib);
                }

                // WEB-10: Canvas-only blue triangle visual grounding (640x360)
                if let Ok((resp, ms)) = mgr
                    .ensure_vision_ready_and_query(
                        MANAGED_LLAMA_V1_ENDPOINT,
                        12_288,
                        true,
                        "Locate the requested geometric shape in this 640x360 canvas image. Return ONLY JSON {\"x\": <0-1000>, \"y\": <0-1000>} for its center in normalized 0..1000 coordinates.",
                        &[],
                        "Locate the blue triangle.",
                        &tri_img_b64,
                        |_, _| {},
                    )
                    .await
                {
                    let hit = parse_xy_from_response(&resp)
                        .map(|pt| point_hits_bbox(pt, tri_bbox, 640, 360))
                        .unwrap_or(false);
                    rec.blue_triangle_ok = Some(hit);
                    rec.blue_triangle_latency_ms = Some(ms);
                    rec.blue_triangle_response = Some(resp);
                }
                if let Some(v) = query_nvidia_vram() {
                    peak_vram = peak_vram.max(v.used_mib);
                }

                // RT-04: Tiny Save (floppy disk) icon visual grounding (640x360)
                if let Ok((resp, ms)) = mgr
                    .ensure_vision_ready_and_query(
                        MANAGED_LLAMA_V1_ENDPOINT,
                        12_288,
                        true,
                        "Locate the small floppy-disk Save icon in the top toolbar of this 640x360 image. Return ONLY JSON {\"x\": <0-1000>, \"y\": <0-1000>} for its center in normalized 0..1000 coordinates.",
                        &[],
                        "Find the small Save icon in the toolbar.",
                        &save_img_b64,
                        |_, _| {},
                    )
                    .await
                {
                    let hit = parse_xy_from_response(&resp)
                        .map(|pt| point_hits_bbox(pt, save_bbox, 640, 360))
                        .unwrap_or(false);
                    rec.tiny_save_icon_ok = Some(hit);
                    rec.tiny_save_icon_latency_ms = Some(ms);
                    rec.tiny_save_icon_response = Some(resp);
                }
                if let Some(v) = query_nvidia_vram() {
                    peak_vram = peak_vram.max(v.used_mib);
                }
            }

            rec.vram_peak_mib = Some(peak_vram);
            mgr.unload_model_async().await;
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            rec.vram_after_unload_mib = query_nvidia_vram().map(|v| v.used_mib);
            rec.orphan_processes_after_unload = count_llama_server_processes();
        }

        println!(
            "[MODEL_MATRIX] id={} load_ok={} load_ms={} api_id={:?} vram_peak={:?}MiB warm_p50={:?}ms sum_ok={} ocr={:?} btn={:?} tri={:?} save_icon={:?} orphans={}",
            rec.model_id,
            rec.load_ok,
            rec.load_ms,
            rec.api_model_id,
            rec.vram_peak_mib,
            rec.warm_text_p50_ms,
            rec.summary_ok,
            rec.ocr_probe_ok,
            rec.blue_button_ok,
            rec.blue_triangle_ok,
            rec.tiny_save_icon_ok,
            rec.orphan_processes_after_unload
        );
        results.push(rec);
    }

    // Write structured evidence report
    let out_path = Path::new("qa/e2e_v2_benchmark/local_model_matrix_v2.json");
    let report = serde_json::json!({
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "runtime_binary": bin.to_string_lossy(),
        "runtime_bytes": rt_val.binary_bytes,
        "runtime_sha256": rt_val.binary_sha256,
        "has_vulkan_dll": rt_val.has_vulkan_dll,
        "gpu_total_mib": query_nvidia_vram().map(|v| v.total_mib),
        "models": results,
    });
    std::fs::write(out_path, serde_json::to_string_pretty(&report).unwrap()).expect("write matrix");

    // Hard P0 assertions on primary local VLM (`holo2-4b-q4_k_s`):
    let holo = report["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model_id"].as_str() == Some(HOLO_MODEL_ID))
        .expect("Holo2-4B must be tested");
    assert_eq!(holo["load_ok"].as_bool(), Some(true), "Holo2-4B must load");
    assert!(
        holo["api_model_id"].as_str().is_some_and(|s| !s.is_empty()),
        "/v1/models must return real model id"
    );
    assert_eq!(
        holo["summary_ok"].as_bool(),
        Some(true),
        "Real local text summary must pass"
    );
    assert_eq!(
        holo["ocr_probe_ok"].as_bool(),
        Some(true),
        "Real local vision OCR must read synthetic card"
    );
    assert_eq!(
        holo["orphan_processes_after_unload"].as_u64(),
        Some(0),
        "Zero orphan llama-server.exe allowed after unload"
    );
}
