//! Offline Multilingual Voice Engine (Telugu, English & Kannada + Fast Voice Mode):
//! - Multi-format `cpal` capture supporting `F32`, `I16`, `U16`, and `I32` audio streams.
//! - Real-time DC-removal + anti-aliased resampling to crisp **16 kHz mono PCM16 WAV** for Whisper.
//! - Synchronous stream-readiness acknowledgement (`mpsc::sync_channel`) so callers NEVER enter
//!   `Listening` before real hardware audio capture is live.
//! - Fast Voice Mode VAD (Voice Activity Detection): auto-detects end of speech after ~950 ms
//!   of silence and triggers immediate local transcription + execution hands-free.
//! - Managed loopback-only `whisper-server.exe` (`127.0.0.1:8178`, CPU OpenBLAS so 0 VRAM conflict
//!   with Holo2-4B on 4 GB GPUs) using `ggml-large-v3-turbo-q5_0.bin` for accurate **Telugu (`te`),
//!   English (`en`), and Kannada (`kn`)** speech recognition with Windows Job Object kill-on-close.
//! - TTS barge-in & echo guard (A1) + verified zero microphone capture after `stop_capture` / `Drop` (A6).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
pub use tokio_util::sync::CancellationToken;

/// Hard cap on in-memory PCM capture (120 seconds) to prevent unbounded RAM growth.
pub const MAX_RECORDING_SECONDS: usize = 120;
/// Advance buffer warning threshold (105 seconds) so long dictations warn before clipping (F35).
pub const RECORDING_WARN_SECONDS: usize = 105;
/// Managed local whisper.cpp HTTP server port (loopback 127.0.0.1 only).
pub const MANAGED_WHISPER_PORT: u16 = 8178;
pub const MANAGED_WHISPER_BASE_URL: &str = "http://127.0.0.1:8178";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceList {
    pub inputs: Vec<String>,
    pub voices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhisperStatusInfo {
    pub binary_installed: bool,
    pub model_installed: bool,
    pub model_name: Option<String>,
    pub running: bool,
    pub endpoint: String,
    pub languages: Vec<String>,
}

struct ManagedWhisperProcess {
    child: std::process::Child,
    model_path: PathBuf,
    #[cfg(target_os = "windows")]
    job_handle: isize,
}

impl ManagedWhisperProcess {
    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(target_os = "windows")]
        if self.job_handle != 0 {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CloseHandle(h: isize) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.job_handle);
            }
            self.job_handle = 0;
        }
    }
}

impl Drop for ManagedWhisperProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(target_os = "windows")]
fn attach_whisper_kill_job(child: &std::process::Child) -> isize {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInfo {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_ops: u64,
        write_ops: u64,
        other_ops: u64,
        read_bytes: u64,
        write_bytes: u64,
        other_bytes: u64,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInfo {
        basic_limit_information: BasicLimitInfo,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *const core::ffi::c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(
            job: isize,
            info_class: u32,
            info: *const core::ffi::c_void,
            info_len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: isize, proc_handle: isize) -> i32;
        fn CloseHandle(h: isize) -> i32;
    }
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    unsafe {
        let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
        if job == 0 {
            return 0;
        }
        let mut info = ExtendedLimitInfo::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok_set = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            (&info as *const ExtendedLimitInfo) as *const core::ffi::c_void,
            core::mem::size_of::<ExtendedLimitInfo>() as u32,
        );
        let ok_assign = AssignProcessToJobObject(job, child.as_raw_handle() as isize);
        if ok_set == 0 || ok_assign == 0 {
            let _ = CloseHandle(job);
            return 0;
        }
        job
    }
}

/// Convert raw audio samples from any supported `cpal::SampleFormat` into normalized mono `i16` PCM
/// plus an adaptive quiet-speech-aware RMS level in `0.0..=1.0`.
pub fn convert_f32_to_mono_i16(
    data: &[f32],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let s = frame[0].clamp(-1.0, 1.0);
        sum_sq += s * s;
        count += 1;
        if out.len() < max_samples {
            out.push((s * i16::MAX as f32) as i16);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

pub fn convert_i16_to_mono_i16(
    data: &[i16],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let raw = frame[0];
        let norm = raw as f32 / i16::MAX as f32;
        sum_sq += norm * norm;
        count += 1;
        if out.len() < max_samples {
            out.push(raw);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

pub fn convert_u16_to_mono_i16(
    data: &[u16],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let centered = (frame[0] as i32) - 32768;
        let clamped = centered.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let norm = clamped as f32 / i16::MAX as f32;
        sum_sq += norm * norm;
        count += 1;
        if out.len() < max_samples {
            out.push(clamped);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

pub fn convert_i32_to_mono_i16(
    data: &[i32],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let s16 = (frame[0] >> 16) as i16;
        let norm = s16 as f32 / i16::MAX as f32;
        sum_sq += norm * norm;
        count += 1;
        if out.len() < max_samples {
            out.push(s16);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

/// Smart live-microphone array mixer: averages all active audio channels cleanly (boosting SNR
/// on stereo/multi-capsule laptop mic arrays) while falling back automatically to active channels.
pub fn mix_f32_to_mono_i16(
    data: &[f32],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    if ch == 1 {
        return convert_f32_to_mono_i16(data, 1, out, max_samples);
    }
    let mut active_mask = vec![false; ch];
    let mut active_count = 0usize;
    for c in 0..ch {
        if data.chunks_exact(ch).take(64).any(|f| f[c].abs() > 0.0005) {
            active_mask[c] = true;
            active_count += 1;
        }
    }
    if active_count == 0 {
        active_mask[0] = true;
        active_count = 1;
    }
    let inv = 1.0f32 / active_count as f32;
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let mut acc = 0.0f32;
        for (idx, &val) in frame.iter().enumerate() {
            if active_mask.get(idx).copied().unwrap_or(false) {
                acc += val;
            }
        }
        let s = (acc * inv).clamp(-1.0, 1.0);
        sum_sq += s * s;
        count += 1;
        if out.len() < max_samples {
            out.push((s * i16::MAX as f32) as i16);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

pub fn mix_i16_to_mono_i16(
    data: &[i16],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    if ch == 1 {
        return convert_i16_to_mono_i16(data, 1, out, max_samples);
    }
    let mut active_mask = vec![false; ch];
    let mut active_count = 0usize;
    for c in 0..ch {
        if data.chunks_exact(ch).take(64).any(|f| f[c].abs() > 16) {
            active_mask[c] = true;
            active_count += 1;
        }
    }
    if active_count == 0 {
        active_mask[0] = true;
        active_count = 1;
    }
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let mut acc: i32 = 0;
        for (idx, &val) in frame.iter().enumerate() {
            if active_mask.get(idx).copied().unwrap_or(false) {
                acc += val as i32;
            }
        }
        let raw = (acc / active_count as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let norm = raw as f32 / i16::MAX as f32;
        sum_sq += norm * norm;
        count += 1;
        if out.len() < max_samples {
            out.push(raw);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

pub fn mix_i32_to_mono_i16(
    data: &[i32],
    channels: usize,
    out: &mut Vec<i16>,
    max_samples: usize,
) -> f32 {
    let ch = channels.max(1);
    if ch == 1 {
        return convert_i32_to_mono_i16(data, 1, out, max_samples);
    }
    let mut active_mask = vec![false; ch];
    let mut active_count = 0usize;
    for c in 0..ch {
        if data.chunks_exact(ch).take(64).any(|f| (f[c] >> 16).abs() > 16) {
            active_mask[c] = true;
            active_count += 1;
        }
    }
    if active_count == 0 {
        active_mask[0] = true;
        active_count = 1;
    }
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    for frame in data.chunks(ch) {
        let mut acc: i32 = 0;
        for (idx, &val) in frame.iter().enumerate() {
            if active_mask.get(idx).copied().unwrap_or(false) {
                acc += (val >> 16) as i32;
            }
        }
        let s16 = (acc / active_count as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let norm = s16 as f32 / i16::MAX as f32;
        sum_sq += norm * norm;
        count += 1;
        if out.len() < max_samples {
            out.push(s16);
        }
    }
    adaptive_quiet_rms(sum_sq, count)
}

/// Anti-aliased resampler converting any microphone sample rate (48 kHz / 44.1 kHz / 32 kHz / 16 kHz)
/// to crisp **16,000 Hz mono PCM16** with DC-offset removal and gentle quiet-speech gain normalization.
/// Preserves clear Telugu, Kannada, and English phonetic detail for `whisper.cpp`.
pub fn resample_pcm16_to_16khz(samples: &[i16], src_rate: u32) -> Vec<i16> {
    if samples.is_empty() {
        return Vec::new();
    }
    let sr = src_rate.max(8_000);
    // 1. Remove DC offset
    let mean = samples.iter().map(|&s| s as f64).sum::<f64>() / samples.len() as f64;
    let centered: Vec<f32> = samples
        .iter()
        .map(|&s| ((s as f64 - mean) / i16::MAX as f64) as f32)
        .collect();

    // 2. Resample to 16 kHz with box anti-aliasing when downsampling >= 1.5x
    let mut resampled: Vec<f32> = if sr == 16_000 {
        centered
    } else {
        let ratio = sr as f64 / 16_000.0;
        let out_len = ((centered.len() as f64 / ratio).round() as usize).max(1);
        let mut out = Vec::with_capacity(out_len);
        if ratio >= 1.5 {
            // Area-average (box anti-alias filter) per output sample window
            for i in 0..out_len {
                let start = (i as f64 * ratio).floor() as usize;
                let end = (((i + 1) as f64 * ratio).ceil() as usize).min(centered.len());
                if end > start {
                    let sum: f32 = centered[start..end].iter().sum();
                    out.push(sum / (end - start) as f32);
                } else if start < centered.len() {
                    out.push(centered[start]);
                } else {
                    out.push(0.0);
                }
            }
        } else {
            for i in 0..out_len {
                let pos = i as f64 * ratio;
                let idx = (pos.floor() as usize).min(centered.len().saturating_sub(1));
                let next = (idx + 1).min(centered.len().saturating_sub(1));
                let frac = (pos - idx as f64) as f32;
                out.push(centered[idx] * (1.0 - frac) + centered[next] * frac);
            }
        }
        out
    };

    // 3. Trim excessive leading/trailing silence (keeping 180 ms clean padding around speech)
    let speech_thresh = 0.012f32;
    let pad = (16_000usize * 180) / 1000;
    if let (Some(first), Some(last)) = (
        resampled.iter().position(|s| s.abs() >= speech_thresh),
        resampled.iter().rposition(|s| s.abs() >= speech_thresh),
    ) {
        let start = first.saturating_sub(pad);
        let end = (last + 1 + pad).min(resampled.len());
        if start > 0 || end < resampled.len() {
            resampled = resampled[start..end].to_vec();
        }
    }

    // 4. Gentle peak normalization for quiet microphones (never amplifies pure silence)
    let peak = resampled
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    if peak > 0.015 && peak < 0.60 {
        let gain = (0.72 / peak).min(6.0);
        for s in &mut resampled {
            *s = (*s * gain).clamp(-0.98, 0.98);
        }
    }

    resampled
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)
        .collect()
}

/// Fast pre-send silence gate on PCM16 WAV bytes: prevents Whisper from hallucinating `"you"`,
/// `"so"`, or `"Thank you."` on pure silence, fan hum, or brief key clicks.
pub fn has_audible_speech_wav(wav_bytes: &[u8]) -> bool {
    if wav_bytes.len() <= 44 {
        return false;
    }
    let pcm_bytes = &wav_bytes[44..];
    let mut peak: i32 = 0;
    for chunk in pcm_bytes.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
        let a = s.abs();
        if a > peak {
            peak = a;
            if peak >= 450 {
                return true;
            }
        }
    }
    false
}

/// Apply 85 Hz 1st-order high-pass filter to remove 50/60/65 Hz AC & laptop fan hum while
/// preserving human speech formants.
fn high_pass_85hz(samples: &[f32], sample_rate: u32) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let rc = 1.0f32 / (2.0 * std::f32::consts::PI * 85.0);
    let dt = 1.0f32 / (sample_rate.max(8_000) as f32);
    let alpha = rc / (rc + dt);
    let mut out = Vec::with_capacity(samples.len());
    let mut prev_y = 0.0f32;
    let mut prev_x = 0.0f32;
    for &x in samples {
        let y = alpha * (prev_y + x - prev_x);
        out.push(y);
        prev_y = y;
        prev_x = x;
    }
    out
}

/// Signal-quality & speech-activity diagnostics computed during V3 single-pass DSP preprocessing.
#[derive(Debug, Clone)]
pub struct PreprocessedSpeech {
    pub pcm_16k: Vec<i16>,
    pub estimated_snr_db: f32,
    pub active_speech_ms: u64,
    pub ambient_noise_dbfs: f32,
    pub peak_dbfs: f32,
    pub clipped_ratio: f32,
    pub raw_duration_ms: u64,
}

/// Real neural decoder statistics extracted from `whisper-server.exe` `response_format=verbose_json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WhisperDecoderStats {
    pub avg_logprob: Option<f32>,
    pub no_speech_prob: Option<f32>,
    pub min_word_prob: Option<f32>,
    pub detected_language: Option<String>,
    pub detected_language_prob: Option<f32>,
}

/// Hardware microphone calibration & live end-to-end offline STT diagnostic report (V3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MicrophoneDiagnosticReport {
    pub device_name: String,
    pub sample_rate_hz: u32,
    pub channels: usize,
    pub active_channels: usize,
    pub sample_format: String,
    pub duration_ms: u64,
    pub ambient_noise_dbfs: f32,
    pub peak_dbfs: f32,
    pub estimated_snr_db: f32,
    pub clipped_pct: f32,
    pub audible_speech_detected: bool,
    pub transcript: String,
    pub detected_language: Option<String>,
    pub confidence: f32,
    pub avg_logprob: Option<f32>,
    pub no_speech_prob: Option<f32>,
    pub stt_latency_ms: Option<u64>,
    pub quality_verdict: String,
    pub recommendations: Vec<String>,
}

/// V3 Single-Pass Audio Preprocessing DSP Pipeline for local Whisper STT:
/// 1. Raw clipping ratio + peak/noise diagnostics measured BEFORE any gain/trimming.
/// 2. DC-offset removal + anti-aliased resampling to 16 kHz mono.
/// 3. 85 Hz 1st-order high-pass filter (strips fan/AC rumble).
/// 4. 20 ms frame-energy + zero-crossing-rate (ZCR) adaptive noise-floor VAD
///    (eliminates false activations on fan hum, keyboard clicks, and broadband noise).
/// 5. Trims leading/trailing dead air with 200 ms acoustic padding.
/// 6. Single RMS-aware AGC with soft `tanh` limiter for quiet/distant microphones (zero double-gain).
pub fn preprocess_pcm16_for_stt(samples: &[i16], src_rate: u32) -> Option<PreprocessedSpeech> {
    if samples.is_empty() {
        return None;
    }
    let sr = src_rate.max(8_000);
    let raw_duration_ms = ((samples.len() as u64) * 1000) / (sr as u64);

    // Measure raw peak & hardware clipping ratio BEFORE any DC shift or AGC
    let mut raw_peak: f32 = 0.0;
    let mut clipped_count: usize = 0;
    for &s in samples {
        let a = (s as i32).abs();
        if a >= 32_600 {
            clipped_count += 1;
        }
        let norm = a as f32 / i16::MAX as f32;
        if norm > raw_peak {
            raw_peak = norm;
        }
    }
    let clipped_ratio = clipped_count as f32 / samples.len() as f32;
    let peak_dbfs = if raw_peak > 1e-6 {
        20.0 * raw_peak.log10()
    } else {
        -96.0
    };

    let mean = samples.iter().map(|&s| s as f64).sum::<f64>() / samples.len() as f64;
    let centered: Vec<f32> = samples
        .iter()
        .map(|&s| ((s as f64 - mean) / i16::MAX as f64) as f32)
        .collect();

    // Anti-aliased resample to 16 kHz
    let resampled_16k: Vec<f32> = if sr == 16_000 {
        centered
    } else {
        let ratio = sr as f64 / 16_000.0;
        let out_len = ((centered.len() as f64 / ratio).round() as usize).max(1);
        let mut out = Vec::with_capacity(out_len);
        if ratio >= 1.5 {
            for i in 0..out_len {
                let start = (i as f64 * ratio).floor() as usize;
                let end = (((i + 1) as f64 * ratio).ceil() as usize).min(centered.len());
                if end > start {
                    let sum: f32 = centered[start..end].iter().sum();
                    out.push(sum / (end - start) as f32);
                } else if start < centered.len() {
                    out.push(centered[start]);
                } else {
                    out.push(0.0);
                }
            }
        } else {
            for i in 0..out_len {
                let pos = i as f64 * ratio;
                let idx = (pos.floor() as usize).min(centered.len().saturating_sub(1));
                let next = (idx + 1).min(centered.len().saturating_sub(1));
                let frac = (pos - idx as f64) as f32;
                out.push(centered[idx] * (1.0 - frac) + centered[next] * frac);
            }
        }
        out
    };

    // 85 Hz HPF
    let hp = high_pass_85hz(&resampled_16k, 16_000);
    let frame_len = 320usize; // 20 ms at 16 kHz
    let n_frames = hp.len() / frame_len;
    if n_frames < 3 {
        return None;
    }

    let mut rms = Vec::with_capacity(n_frames);
    let mut zcr = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let sl = &hp[f * frame_len..(f + 1) * frame_len];
        let mut sq = 0.0f32;
        let mut crossings = 0usize;
        for i in 0..frame_len {
            sq += sl[i] * sl[i];
            if i > 0 && ((sl[i] >= 0.0) != (sl[i - 1] >= 0.0)) {
                crossings += 1;
            }
        }
        rms.push((sq / frame_len as f32).sqrt());
        zcr.push(crossings as f32 / (frame_len - 1) as f32);
    }

    let mut sorted_rms = rms.clone();
    sorted_rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let noise_floor = sorted_rms[(n_frames / 10).min(n_frames - 1)];
    let ambient_noise_dbfs = if noise_floor > 1e-6 {
        20.0 * noise_floor.log10()
    } else {
        -96.0
    };
    // Cap ambient noise floor at 0.06 (-24 dBFS) for VAD threshold computation so continuous
    // push-to-talk speech with minimal silence padding is NEVER falsely rejected as silence!
    let speech_thresh = (noise_floor.min(0.06) * 2.5 + 0.004).max(0.008);

    // Preserve voiced speech and clean fricatives while trimming hiss/DC rumble
    let raw_speech: Vec<bool> = (0..n_frames)
        .map(|i| rms[i] >= speech_thresh && zcr[i] >= 0.010 && zcr[i] <= 0.38)
        .collect();

    // 5-frame (100 ms) sliding neighborhood voting rejects single-click keystrokes/pops
    let mut active_indices = Vec::new();
    for i in 0..n_frames {
        let lo = i.saturating_sub(2);
        let hi = (i + 3).min(n_frames);
        let votes = raw_speech[lo..hi].iter().filter(|&&b| b).count();
        if votes >= 3 {
            active_indices.push(i);
        }
    }
    if active_indices.len() < 5 {
        return None;
    }

    let pad_frames = 10usize; // 200 ms padding
    let start_f = active_indices[0].saturating_sub(pad_frames);
    let end_f = (active_indices[active_indices.len() - 1] + 1 + pad_frames).min(n_frames);
    let mut trimmed = hp[start_f * frame_len..end_f * frame_len].to_vec();

    // Compute median active speech RMS & SNR estimate
    let mut active_rms_vals: Vec<f32> = active_indices.iter().map(|&i| rms[i]).collect();
    active_rms_vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let active_rms = active_rms_vals[active_rms_vals.len() / 2];
    let estimated_snr_db = if noise_floor > 1e-5 {
        20.0 * (active_rms / noise_floor).max(1.0).log10()
    } else {
        35.0
    };

    // Single RMS-aware AGC with soft tanh limiter (amplifies quiet/distant mics cleanly, zero double-gain)
    if active_rms > 1e-4 {
        let gain = (0.11 / active_rms).clamp(0.5, 10.0);
        for s in &mut trimmed {
            *s = ((*s * gain) / 0.92).tanh() * 0.92;
        }
    }

    let pcm_16k: Vec<i16> = trimmed
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)
        .collect();
    let active_speech_ms = (active_indices.len() as u64) * 20;

    Some(PreprocessedSpeech {
        pcm_16k,
        estimated_snr_db,
        active_speech_ms,
        ambient_noise_dbfs,
        peak_dbfs,
        clipped_ratio,
        raw_duration_ms,
    })
}

/// Extract PCM16 samples and sample rate from a canonical mono PCM16 WAV buffer.
pub fn decode_wav_pcm16(wav_bytes: &[u8]) -> Option<(Vec<i16>, u32)> {
    if wav_bytes.len() <= 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        return None;
    }
    let sr = u32::from_le_bytes([wav_bytes[24], wav_bytes[25], wav_bytes[26], wav_bytes[27]]).max(8_000);
    // Find the "data" subchunk cleanly (handles optional extra WAV metadata chunks)
    let mut off = 12usize;
    while off + 8 <= wav_bytes.len() {
        let id = &wav_bytes[off..off + 4];
        let size = u32::from_le_bytes([
            wav_bytes[off + 4],
            wav_bytes[off + 5],
            wav_bytes[off + 6],
            wav_bytes[off + 7],
        ]) as usize;
        if id == b"data" {
            let start = off + 8;
            let end = (start + size).min(wav_bytes.len());
            let mut pcm = Vec::with_capacity((end - start) / 2);
            for ch in wav_bytes[start..end].chunks_exact(2) {
                pcm.push(i16::from_le_bytes([ch[0], ch[1]]));
            }
            return Some((pcm, sr));
        }
        off = off.saturating_add(8).saturating_add(size);
    }
    None
}

/// Split long 16 kHz PCM utterances (> 6.4 s) cleanly at lowest-energy silence valleys so fast
/// `-ac 384` (7.68 s) Whisper servers NEVER truncate or enter repetition loops on long commands!
pub fn split_pcm16_at_silence_valleys(pcm_16k: &[i16], max_chunk_samples: usize) -> Vec<Vec<i16>> {
    let max_len = max_chunk_samples.max(16_000 * 4);
    if pcm_16k.len() <= max_len {
        return vec![pcm_16k.to_vec()];
    }
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    let min_step = 16_000 * 3 + 8_000; // 3.5 s
    let win = (16_000 * 80) / 1000; // 80 ms energy window
    let overlap = (16_000 * 160) / 1000; // 160 ms overlap for clean word continuity
    let step = (16_000 * 20) / 1000; // 20 ms scan stride

    while pos < pcm_16k.len() {
        if pcm_16k.len() - pos <= max_len {
            chunks.push(pcm_16k[pos..].to_vec());
            break;
        }
        let search_start = pos + min_step;
        let search_end = (pos + max_len).min(pcm_16k.len().saturating_sub(win));
        let mut best_cut = search_end;
        let mut best_energy = f64::MAX;
        let mut c = search_start;
        while c < search_end {
            let energy: f64 = pcm_16k[c..c + win]
                .iter()
                .map(|&s| {
                    let f = s as f64;
                    f * f
                })
                .sum::<f64>()
                / (win as f64);
            if energy < best_energy {
                best_energy = energy;
                best_cut = c + win / 2;
            }
            c += step;
        }
        chunks.push(pcm_16k[pos..best_cut].to_vec());
        pos = best_cut.saturating_sub(overlap).max(pos + min_step);
    }
    chunks
}

fn norm_word_key(w: &str) -> String {
    w.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Stitch chunked transcripts seamlessly while deduplicating 1..4 overlapping boundary words.
pub fn stitch_chunk_transcripts(parts: &[String]) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in parts {
        let words: Vec<&str> = part.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.extend(words.into_iter().map(str::to_string));
            continue;
        }
        let max_k = out.len().min(words.len()).min(4);
        let mut drop_n = 0usize;
        for k in (1..=max_k).rev() {
            let tail_matches = (0..k).all(|i| {
                let a = norm_word_key(&out[out.len() - k + i]);
                let b = norm_word_key(words[i]);
                !a.is_empty() && a == b
            });
            if tail_matches {
                drop_n = k;
                break;
            }
        }
        out.extend(words[drop_n..].iter().map(|s| (*s).to_string()));
    }
    out.join(" ")
}

/// Detect known Whisper silence/noise hallucinations AND pathological repetition loops.
pub fn is_likely_whisper_hallucination_or_loop(text: &str) -> bool {
    let clean = text
        .trim()
        .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '…' | '"' | '\''))
        .trim()
        .to_lowercase();
    if clean.is_empty() {
        return true;
    }
    if matches!(
        clean.as_str(),
        "you"
            | "so"
            | "um"
            | "uh"
            | "hmm"
            | "oh"
            | "ah"
            | "thank you"
            | "thanks"
            | "thanks for watching"
            | "thank you for watching"
            | "bye"
            | "bye bye"
            | "mbc"
            | "amara.org"
            | "subtitles by the amara.org community"
    ) || clean.starts_with("subtitles by ")
    {
        return true;
    }
    let words: Vec<String> = clean
        .split_whitespace()
        .map(norm_word_key)
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 6 {
        let unique: std::collections::HashSet<&String> = words.iter().collect();
        if (unique.len() as f32) / (words.len() as f32) < 0.28 {
            return true;
        }
        // Catch 3+ consecutive repeats of any 1..=3 word phrase (e.g. "Thank you. Thank you. Thank you.")
        for span in 1..=3 {
            if words.len() >= span * 3 {
                for start in 0..=(words.len() - span * 3) {
                    let pat = &words[start..start + span];
                    if &words[start + span..start + span * 2] == pat
                        && &words[start + span * 2..start + span * 3] == pat
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Conservative post-ASR normalization for Indian English / Hinglish / technical command spacing
/// (never alters intended meaning!).
pub fn normalize_voice_command_transcript(raw: &str) -> String {
    let cleaned = clean_whisper_transcript(raw);
    if cleaned.is_empty() {
        return String::new();
    }
    let mut s = cleaned;
    // Fix common Whisper compound merges & phonetic slips on Hinglish verbs ("OpenKaro" / "Open Carrow" -> "open karo")
    for (from, to) in [
        ("OpenKaro", "open karo"),
        ("openkaro", "open karo"),
        ("OpenCarrow", "open karo"),
        ("Open Carrow", "open karo"),
        ("open carrow", "open karo"),
        ("SearchKaro", "search karo"),
        ("searchkaro", "search karo"),
        ("Search Carrow", "search karo"),
        ("Enable Carrow", "enable karo"),
        ("enable carrow", "enable karo"),
        ("BandKaro", "band karo"),
        ("bandkaro", "band karo"),
        ("Band Carrow", "band karo"),
        ("Ctrl-C", "Ctrl+C"),
        ("Ctrl-V", "Ctrl+V"),
        ("Ctrl-A", "Ctrl+A"),
        ("Ctrl-Z", "Ctrl+Z"),
        ("Ctrl-L", "Ctrl+L"),
        ("Ctrl-T", "Ctrl+T"),
    ] {
        s = s.replace(from, to);
    }
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    collapse_consecutive_phrase_loops(&s)
}

/// Recover commands when Whisper loops an exact 1–6 word phrase 3+ times consecutively
/// (e.g., `"open Google Chrome open Google Chrome open Google Chrome"` -> `"open Google Chrome"`).
fn collapse_consecutive_phrase_loops(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() < 3 {
        return text.to_string();
    }
    let keys: Vec<String> = words.iter().map(|w| norm_word_key(w)).collect();
    let mut out: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0usize;
    while i < words.len() {
        let mut collapsed = false;
        for period in 1..=6usize {
            if i + period * 3 <= words.len() && !keys[i].is_empty() {
                let first = &keys[i..i + period];
                let mut reps = 1usize;
                while i + (reps + 1) * period <= words.len()
                    && keys[i + reps * period..i + (reps + 1) * period] == *first
                {
                    reps += 1;
                }
                if reps >= 3 {
                    out.extend_from_slice(&words[i..i + period]);
                    i += reps * period;
                    collapsed = true;
                    break;
                }
            }
        }
        if !collapsed {
            out.push(words[i]);
            i += 1;
        }
    }
    out.join(" ")
}

/// Calibrated confidence assessment combining real Whisper neural decoder probabilities
/// (`avg_logprob`, `no_speech_prob`, word probability) with acoustic SNR & clipping diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceConfidenceAssessment {
    pub confidence: f32,
    pub needs_clarification: bool,
    pub clarification_question: Option<String>,
    #[serde(default)]
    pub avg_logprob: Option<f32>,
    #[serde(default)]
    pub no_speech_prob: Option<f32>,
    #[serde(default)]
    pub detected_language: Option<String>,
    #[serde(default)]
    pub estimated_snr_db: f32,
    #[serde(default)]
    pub clipped_ratio: f32,
    #[serde(default)]
    pub transcription_ms: u64,
}

/// Extract clean text and genuine decoder statistics from `whisper-server.exe`'s
/// `response_format=verbose_json` response, filtering out ghost segments where
/// `no_speech_prob > 0.72 && avg_logprob < -1.0`.
pub fn parse_whisper_verbose_json(json: &serde_json::Value) -> (String, WhisperDecoderStats) {
    let detected_language = json
        .get("detected_language")
        .or_else(|| json.get("language"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let detected_language_prob = json
        .get("detected_language_probability")
        .and_then(|v| v.as_f64())
        .map(|f| f as f32);

    if let Some(segments) = json.get("segments").and_then(|v| v.as_array()) {
        let mut kept_texts: Vec<String> = Vec::new();
        let mut weighted_logprob_sum = 0.0f64;
        let mut weight_total = 0.0f64;
        let mut max_no_speech: Option<f32> = None;
        let mut min_word_prob: Option<f32> = None;

        for seg in segments {
            let seg_text = seg.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
            if seg_text.is_empty() {
                continue;
            }
            let avg_lp = seg
                .get("avg_logprob")
                .and_then(|v| v.as_f64())
                .map(|f| f as f32);
            let nsp = seg
                .get("no_speech_prob")
                .and_then(|v| v.as_f64())
                .map(|f| f as f32);

            // Drop pure neural-VAD noise hallucinations
            if nsp.unwrap_or(0.0) > 0.72 && avg_lp.unwrap_or(-2.0) < -1.0 {
                continue;
            }
            kept_texts.push(seg_text.to_string());
            let w = (seg_text.split_whitespace().count().max(1)) as f64;
            if let Some(lp) = avg_lp {
                weighted_logprob_sum += (lp as f64) * w;
                weight_total += w;
            }
            if let Some(p) = nsp {
                max_no_speech = Some(max_no_speech.map_or(p, |cur| cur.max(p)));
            }
            if let Some(words) = seg.get("words").and_then(|v| v.as_array()) {
                for word in words {
                    let wtxt = word.get("word").and_then(|v| v.as_str()).unwrap_or("").trim();
                    if wtxt.chars().any(|c| c.is_alphanumeric()) {
                        if let Some(wp) = word.get("probability").and_then(|v| v.as_f64()) {
                            let wp_f = wp as f32;
                            min_word_prob = Some(min_word_prob.map_or(wp_f, |cur| cur.min(wp_f)));
                        }
                    }
                }
            }
        }

        let combined = if kept_texts.is_empty() && segments.is_empty() {
            json.get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            kept_texts.join(" ")
        };

        let avg_logprob = if weight_total > 0.0 {
            Some((weighted_logprob_sum / weight_total) as f32)
        } else {
            None
        };
        return (
            combined,
            WhisperDecoderStats {
                avg_logprob,
                no_speech_prob: max_no_speech,
                min_word_prob,
                detected_language,
                detected_language_prob,
            },
        );
    }

    (
        json.get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        WhisperDecoderStats {
            detected_language,
            detected_language_prob,
            ..Default::default()
        },
    )
}

pub fn assess_voice_transcript_confidence(
    transcript: &str,
    estimated_snr_db: f32,
    active_speech_ms: u64,
) -> VoiceConfidenceAssessment {
    assess_voice_transcript_confidence_with_decoder(
        transcript,
        estimated_snr_db,
        active_speech_ms,
        None,
        0.0,
        0,
    )
}

/// Calibrated confidence scoring combining real Whisper decoder log-probabilities, neural
/// `no_speech_prob`, acoustic SNR, clipping ratio, and command-length sanity.
pub fn assess_voice_transcript_confidence_with_decoder(
    transcript: &str,
    estimated_snr_db: f32,
    active_speech_ms: u64,
    decoder: Option<&WhisperDecoderStats>,
    clipped_ratio: f32,
    transcription_ms: u64,
) -> VoiceConfidenceAssessment {
    let trimmed = transcript.trim();
    let avg_logprob = decoder.and_then(|d| d.avg_logprob);
    let no_speech_prob = decoder.and_then(|d| d.no_speech_prob);
    let detected_language = decoder.and_then(|d| d.detected_language.clone());

    if trimmed.is_empty() || is_likely_whisper_hallucination_or_loop(trimmed) {
        return VoiceConfidenceAssessment {
            confidence: 0.0,
            needs_clarification: true,
            clarification_question: Some(
                "I didn't catch a clear voice command — please repeat it clearly.".to_string(),
            ),
            avg_logprob,
            no_speech_prob,
            detected_language,
            estimated_snr_db,
            clipped_ratio,
            transcription_ms,
        };
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    let low = trimmed.to_lowercase();
    let known_single_word_cmds = [
        "stop", "pause", "resume", "continue", "cancel", "yes", "no", "send", "mute", "unmute",
        "minimize", "maximize", "back", "forward", "repeat", "copy", "paste",
        "रुको", "हाँ", "नहीं", "ఆపు", "అవును", "వద్దు", "ನಿಲ್ಲಿಸು", "ಹೌದು", "ಬೇಡ",
    ];
    let is_known_short = words.len() == 1
        && known_single_word_cmds
            .iter()
            .any(|k| low.trim_matches(['.', '!', '?']) == *k);

    // Base confidence comes directly from Whisper's real neural avg_logprob (`exp(avg_logprob)`)
    // and speech presence (`1 - no_speech_prob`) whenever verbose_json stats are present!
    let mut conf = if let Some(lp) = avg_logprob {
        let token_prob = lp.clamp(-3.0, 0.0).exp();
        let speech_prob = 1.0 - no_speech_prob.unwrap_or(0.0).clamp(0.0, 0.98);
        (token_prob * 0.78 + speech_prob * 0.22).clamp(0.0, 1.0)
    } else {
        // Fallback strictly for unit tests / external endpoints returning plain text without logprobs
        0.85f32
    };

    if let Some(nsp) = no_speech_prob {
        if nsp > 0.65 {
            conf -= 0.28;
        } else if nsp > 0.45 {
            conf -= 0.12;
        }
    }
    if estimated_snr_db < 6.0 {
        conf -= 0.22;
    } else if estimated_snr_db < 10.0 {
        conf -= 0.08;
    }
    if clipped_ratio > 0.05 {
        conf -= 0.14;
    }
    if active_speech_ms < 220 && !is_known_short {
        conf -= 0.28;
    }
    if words.len() == 1 && !is_known_short && trimmed.chars().count() <= 4 {
        conf -= 0.42;
    }
    let conf = conf.clamp(0.0, 1.0);
    if conf < 0.55 {
        VoiceConfidenceAssessment {
            confidence: conf,
            needs_clarification: true,
            clarification_question: Some(format!(
                "I heard \"{trimmed}\" ({:.0}% confidence, SNR {:.0} dB). Did you mean to run this command, or can you repeat it?",
                conf * 100.0,
                estimated_snr_db
            )),
            avg_logprob,
            no_speech_prob,
            detected_language,
            estimated_snr_db,
            clipped_ratio,
            transcription_ms,
        }
    } else {
        VoiceConfidenceAssessment {
            confidence: conf,
            needs_clarification: false,
            clarification_question: None,
            avg_logprob,
            no_speech_prob,
            detected_language,
            estimated_snr_db,
            clipped_ratio,
            transcription_ms,
        }
    }
}

/// Soft-gain curve so quiet speech (A1) produces clear visual level feedback without clipping normal speech.
fn adaptive_quiet_rms(sum_sq: f32, count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let rms = (sum_sq / count as f32).sqrt();
    if rms < 0.0015 {
        0.0
    } else {
        (rms.sqrt() * 1.6).min(1.0)
    }
}

/// Normalize configured voice language (`"auto"` | `"en"` | `"hi"` | `"te"` | `"kn"`).
pub fn normalize_voice_language(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "en" | "english" | "en-in" | "indian english" => "en",
        "hi" | "hindi" | "hinglish" | "हिंदी" | "हिन्दी" => "hi",
        "te" | "telugu" | "తెలుగు" => "te",
        "kn" | "kannada" | "ಕನ್ನಡ" => "kn",
        _ => "auto",
    }
}

/// Clean Whisper non-speech artifacts without altering real English, Telugu, or Kannada speech.
pub fn clean_whisper_transcript(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut s = trimmed.to_string();
    for marker in [
        "[BLANK_AUDIO]",
        "(BLANK_AUDIO)",
        "[Silence]",
        "(silence)",
        "[Music]",
        "(music)",
        "[No speech]",
    ] {
        s = s.replace(marker, "");
    }
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    collapse_consecutive_phrase_loops(&s)
}

#[derive(Debug, Clone)]
pub struct VoiceStreamChunk {
    pub utterance_id: u64,
    pub is_final: bool,
    pub wav_bytes: Vec<u8>,
}

const COMPLETE_CLAUSE_HOLD_MS: u64 = 840;
const INCOMPLETE_CLAUSE_HOLD_MS: u64 = 1_500;
const ENDPOINT_POLL_MS: u64 = 35;

fn clause_silence_hold_ms(text: &str) -> u64 {
    let trailing = text
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_matches(|ch: char| ch.is_ascii_punctuation() || matches!(ch, '।' | '…' | '“' | '”'))
        .to_ascii_lowercase();
    match trailing.as_str() {
        "" | "and" | "then" | "to" | "in" | "for" | "with" | "on" | "at" | "from"
        | "search" | "type" | "send" | "open" | "go" | "play" | "save" | "put"
        | "aur" | "phir" | "mein" | "ke" | "liye" | "karo"
        | "और" | "फिर" | "में" | "लिए" | "साथ" | "को" | "पर" | "खोलो" | "भेजो"
        | "వెతుకు" | "తెరువు" | "పంపు" | "మరియు" | "తర్వాత" | "కోసం" | "లో" | "తో" | "కి"
        | "ಮತ್ತು" | "ನಂತರ" | "ಗಾಗಿ" | "ಜೊತೆ" | "ತೆರೆ" | "ಹುಡುಕು" | "ಕಳುಹಿಸು" => {
            INCOMPLETE_CLAUSE_HOLD_MS
        }
        _ => COMPLETE_CLAUSE_HOLD_MS,
    }
}

#[derive(Default)]
struct VoiceEndpoint {
    utterance_id: u64,
    partial: Option<(usize, u64)>,
}

impl VoiceEndpoint {
    fn begin(&mut self, utterance_id: u64) {
        self.utterance_id = utterance_id;
        self.partial = None;
    }

    fn silence_hold_ms(&self, last_speech_sample: usize) -> u64 {
        match self.partial {
            Some((covered, hold_ms)) if covered >= last_speech_sample => hold_ms,
            _ => INCOMPLETE_CLAUSE_HOLD_MS,
        }
    }
}

/// Number of raw mono PCM16 samples in a WAV produced by this capture engine.
pub fn captured_sample_count(wav: &[u8]) -> usize {
    wav.len().saturating_sub(44) / 2
}

/// A longer recording can reuse its partial only when every additional PCM sample
/// is digital silence. Quiet speech below the VAD threshold still requires decoding.
pub fn can_reuse_captured_partial(
    wav: &[u8],
    partial_samples: usize,
    partial_text: &str,
) -> bool {
    let Some(rate) = wav.get(24..28).and_then(|bytes| bytes.try_into().ok()) else {
        return false;
    };
    let Some(tail) = wav.get(44usize.saturating_add(partial_samples.saturating_mul(2))..) else {
        return false;
    };
    let hold = clause_silence_hold_ms(partial_text);
    let allowance = u64::from(u32::from_le_bytes(rate)) * (hold + ENDPOINT_POLL_MS) / 1000 * 2;
    partial_samples > 0 && tail.len() as u64 <= allowance && tail.iter().all(|byte| *byte == 0)
}

pub struct VoiceEngine {
    mic_active: Arc<AtomicBool>,
    continuous_active: Arc<AtomicBool>,
    tts_active: Arc<AtomicBool>,
    buffer_warned: Arc<AtomicBool>,
    whisper_healthy: Arc<AtomicBool>,
    endpoint: Arc<Mutex<VoiceEndpoint>>,
    http_client: reqwest::Client,
    samples: Arc<Mutex<Vec<i16>>>,
    sample_rate: Arc<Mutex<u32>>,
    tts_child: Arc<Mutex<Option<std::process::Child>>>,
    whisper_proc: Arc<Mutex<Option<ManagedWhisperProcess>>>,
    whisper_start_lock: Arc<tokio::sync::Mutex<()>>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl VoiceEngine {
    pub fn new() -> Self {
        let http_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(4)
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            mic_active: Arc::new(AtomicBool::new(false)),
            continuous_active: Arc::new(AtomicBool::new(false)),
            tts_active: Arc::new(AtomicBool::new(false)),
            buffer_warned: Arc::new(AtomicBool::new(false)),
            whisper_healthy: Arc::new(AtomicBool::new(false)),
            endpoint: Arc::new(Mutex::new(VoiceEndpoint::default())),
            http_client,
            samples: Arc::new(Mutex::new(Vec::new())),
            sample_rate: Arc::new(Mutex::new(16_000)),
            tts_child: Arc::new(Mutex::new(None)),
            whisper_proc: Arc::new(Mutex::new(None)),
            whisper_start_lock: Arc::new(tokio::sync::Mutex::new(())),
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    pub fn update_endpoint_partial(
        &self,
        utterance_id: u64,
        sample_count: usize,
        text: &str,
        needs_clarification: bool,
    ) {
        let mut endpoint = self.endpoint.lock().unwrap_or_else(|e| e.into_inner());
        if endpoint.utterance_id == utterance_id
            && endpoint.partial.is_none_or(|(previous, _)| sample_count >= previous)
        {
            let hold_ms = if needs_clarification {
                INCOMPLETE_CLAUSE_HOLD_MS
            } else {
                clause_silence_hold_ms(text)
            };
            endpoint.partial = Some((sample_count, hold_ms));
        }
    }

    pub fn is_mic_active(&self) -> bool {
        self.mic_active.load(Ordering::SeqCst)
    }

    pub fn is_continuous_active(&self) -> bool {
        self.continuous_active.load(Ordering::SeqCst)
    }

    pub fn is_tts_active(&self) -> bool {
        self.tts_active.load(Ordering::SeqCst)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_near_buffer_limit(&self) -> bool {
        self.buffer_warned.load(Ordering::Relaxed)
    }

    pub fn is_whisper_running(&self) -> bool {
        let mut guard = self.whisper_proc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_mut() {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return true;
            }
            *guard = None;
        }
        false
    }

    pub fn whisper_pid(&self) -> Option<u32> {
        let mut guard = self.whisper_proc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_mut() {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return Some(proc.child.id());
            }
            *guard = None;
        }
        None
    }

    /// Locate installed `whisper-server.exe` (managed `%LOCALAPPDATA%\NeuroNest\runtime\whisper-cpp`,
    /// exe directory, or `PATH`).
    pub fn find_whisper_server() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let bin_name = "whisper-server.exe";
        #[cfg(not(target_os = "windows"))]
        let bin_name = "whisper-server";

        let base = super::storage::app_data_root()
            .join("runtime")
            .join("whisper-cpp");

        let candidates = [
            base.join("Release").join(bin_name),
            base.join(bin_name),
            base.join("bin").join(bin_name),
        ];
        for c in candidates {
            if c.is_file() {
                return Some(c);
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sibling = dir.join(bin_name);
                if sibling.is_file() {
                    return Some(sibling);
                }
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(bin_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// Locate best installed multilingual Whisper GGML model in `%LOCALAPPDATA%\NeuroNest\models`.
    /// Uses fast `ggml-small-q5_1.bin` (~1.0 s p50, 190 MB RAM, 2.3% WER) for English/Hindi/Hinglish/Auto
    /// and `ggml-large-v3-turbo-q5_0.bin` when explicitly targeting Telugu (`te`) or Kannada (`kn`) scripts.
    pub fn find_whisper_model() -> Option<PathBuf> {
        Self::find_whisper_model_for_language("auto")
    }

    pub fn find_whisper_model_for_language(language: &str) -> Option<PathBuf> {
        let models_dir = super::storage::app_data_root().join("models");
        let lang = normalize_voice_language(language);
        let prefer_large = matches!(lang, "te" | "kn");
        let preferred: &[&str] = if prefer_large {
            &[
                "ggml-large-v3-turbo-q5_0.bin",
                "ggml-large-v3-turbo.bin",
                "ggml-medium-q5_0.bin",
                "ggml-small-q5_1.bin",
                "ggml-base.bin",
            ]
        } else {
            &[
                "ggml-small-q5_1.bin",
                "ggml-large-v3-turbo-q5_0.bin",
                "ggml-large-v3-turbo.bin",
                "ggml-medium-q5_0.bin",
                "ggml-base.bin",
            ]
        };
        for name in preferred {
            let p = models_dir.join(name);
            if p.is_file() && std::fs::metadata(&p).map(|m| m.len() > 10_000_000).unwrap_or(false) {
                return Some(p);
            }
        }
        if let Ok(rd) = std::fs::read_dir(&models_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    let low = fname.to_lowercase();
                    if low.starts_with("ggml-")
                        && low.ends_with(".bin")
                        && !low.contains(".en.")
                        && std::fs::metadata(&p).map(|m| m.len() > 10_000_000).unwrap_or(false)
                    {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    pub fn whisper_status(&self) -> WhisperStatusInfo {
        let bin = Self::find_whisper_server();
        let model = Self::find_whisper_model();
        WhisperStatusInfo {
            binary_installed: bin.is_some(),
            model_installed: model.is_some(),
            model_name: model
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().to_string()),
            running: self.is_whisper_running(),
            endpoint: MANAGED_WHISPER_BASE_URL.to_string(),
            languages: vec![
                "auto".to_string(),
                "en".to_string(),
                "hi".to_string(),
                "te".to_string(),
                "kn".to_string(),
            ],
        }
    }

    pub fn stop_whisper_server(&self) {
        self.whisper_healthy.store(false, Ordering::SeqCst);
        if let Some(mut proc) = self
            .whisper_proc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            proc.terminate();
        }
    }

    /// Ensure the managed loopback `whisper-server.exe` is running and healthy on `127.0.0.1:8178`
    /// using CPU OpenBLAS (0 MiB VRAM so it runs smoothly alongside GPU-resident Holo2-4B).
    pub async fn ensure_whisper_ready(&self) -> Result<String, String> {
        self.ensure_whisper_ready_for_language("auto").await
    }

    pub async fn ensure_whisper_ready_for_language(&self, language: &str) -> Result<String, String> {
        let _guard = self.whisper_start_lock.lock().await;
        let desired_model = Self::find_whisper_model_for_language(language).ok_or_else(|| {
            "Offline multilingual Whisper model (ggml-small-q5_1.bin or ggml-large-v3-turbo-q5_0.bin) not found in %LOCALAPPDATA%\\NeuroNest\\models."
                .to_string()
        })?;

        let running_same_model = {
            let mut guard = self.whisper_proc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(proc) = guard.as_mut() {
                if matches!(proc.child.try_wait(), Ok(None)) {
                    proc.model_path == desired_model
                } else {
                    *guard = None;
                    false
                }
            } else {
                false
            }
        };

        // 1. Reuse already-warm server if it is serving the desired model (or user-started external server)
        if (running_same_model || !self.is_whisper_running())
            && probe_whisper_ready_with_client(&self.http_client, MANAGED_WHISPER_BASE_URL).await
        {
            self.whisper_healthy.store(true, Ordering::SeqCst);
            return Ok(MANAGED_WHISPER_BASE_URL.to_string());
        }

        let bin = Self::find_whisper_server().ok_or_else(|| {
            "Offline whisper-server.exe not found in %LOCALAPPDATA%\\NeuroNest\\runtime\\whisper-cpp."
                .to_string()
        })?;

        self.stop_whisper_server();
        self.spawn_whisper_server(&bin, &desired_model)?;

        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if !self.is_whisper_running() {
                return Err(
                    "Local whisper-server.exe exited unexpectedly while loading multilingual speech model."
                        .to_string(),
                );
            }
            if probe_whisper_ready_with_client(&self.http_client, MANAGED_WHISPER_BASE_URL).await {
                self.whisper_healthy.store(true, Ordering::SeqCst);
                return Ok(MANAGED_WHISPER_BASE_URL.to_string());
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        self.stop_whisper_server();
        Err("Timed out waiting for local multilingual whisper-server to become ready.".to_string())
    }

    fn spawn_whisper_server(&self, bin: &Path, model: &Path) -> Result<(), String> {
        // Use up to 6 physical CPU threads (optimal for Ryzen 5 5600H 6C/12T OpenBLAS GEMM without
        // SMT cache thrashing) and --no-gpu so Whisper uses 0 MiB VRAM alongside Holo2-4B.
        let threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(4, 6))
            .unwrap_or(6);

        let mut cmd = std::process::Command::new(bin);
        if let Some(parent) = bin.parent() {
            cmd.current_dir(parent);
        }
        cmd.args([
            "--host",
            "127.0.0.1",
            "--port",
            &MANAGED_WHISPER_PORT.to_string(),
            "-m",
            &model.to_string_lossy(),
            "-t",
            &threads.to_string(),
            "-l",
            "auto",
            "-bo",
            "1",
            "-bs",
            "1",
            "-ac",
            "224",
            "-fa",
            "-nt",
            "-nf",
            "-nlp",
            "--suppress-nst",
            "--no-gpu",
        ]);
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed launching {}: {e}", bin.display()))?;

        #[cfg(target_os = "windows")]
        let job_handle = attach_whisper_kill_job(&child);

        *self.whisper_proc.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(ManagedWhisperProcess {
                child,
                model_path: model.to_path_buf(),
                #[cfg(target_os = "windows")]
                job_handle,
            });
        Ok(())
    }

    pub fn list_devices() -> AudioDeviceList {
        let mut inputs = Vec::new();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            use cpal::traits::{DeviceTrait, HostTrait};
            let host = cpal::default_host();
            if let Ok(devs) = host.input_devices() {
                for d in devs {
                    if let Ok(desc) = d.description() {
                        inputs.push(desc.name().to_string());
                    }
                }
            }
        }
        let voices = vec!["System Default (Offline)".to_string()];
        AudioDeviceList { inputs, voices }
    }

    /// Start real microphone capture via `cpal` (push-to-talk, manual stop).
    pub fn start_capture<F>(&self, selected_mic: &str, on_level: F) -> Result<(), String>
    where
        F: Fn(f32) + Send + Sync + 'static,
    {
        self.start_capture_with_vad(selected_mic, false, on_level, || {})
    }

    /// Start real microphone capture via `cpal`, supporting F32/I16/U16/I32 formats, stopping any
    /// active TTS output first (A1 echo/barge-in safety), waiting for synchronous hardware readiness,
    /// and optionally auto-stopping on end-of-speech silence for fast hands-free Voice Mode!
    pub fn start_capture_with_vad<F, G>(
        &self,
        selected_mic: &str,
        auto_stop_on_silence: bool,
        on_level: F,
        on_auto_stop: G,
    ) -> Result<(), String>
    where
        F: Fn(f32) + Send + Sync + 'static,
        G: FnOnce() + Send + 'static,
    {
        // A1 Echo Suppression / Barge-In: halt assistant TTS immediately before opening mic
        if self.is_tts_active() {
            self.stop_speaking();
            std::thread::sleep(Duration::from_millis(50));
        }

        if self.mic_active.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.endpoint.lock().unwrap_or_else(|e| e.into_inner()).begin(0);
        self.buffer_warned.store(false, Ordering::SeqCst);
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let active = self.mic_active.clone();
            let endpoint = self.endpoint.clone();
            let warned = self.buffer_warned.clone();
            let samples = self.samples.clone();
            let rate_holder = self.sample_rate.clone();
            let last_err = self.last_error.clone();
            let on_level = Arc::new(on_level);
            let latest_level = Arc::new(Mutex::new(0.0f32));
            let preferred_mic = selected_mic.to_string();
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

            std::thread::spawn(move || {
                use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
                let host = cpal::default_host();
                let device = if !preferred_mic.is_empty() && preferred_mic != "default" {
                    let exact = host.input_devices().ok().and_then(|mut iter| {
                        iter.find(|d| {
                            d.description()
                                .map(|desc| desc.name() == preferred_mic)
                                .unwrap_or(false)
                        })
                    });
                    if exact.is_some() {
                        exact
                    } else {
                        let msg = format!(
                            "Selected microphone '{preferred_mic}' is unavailable; select another microphone in Settings."
                        );
                        *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                } else {
                    host.default_input_device()
                };

                let Some(device) = device else {
                    let msg = "No active microphone input device detected on this system.".to_string();
                    *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                    active.store(false, Ordering::SeqCst);
                    let _ = ready_tx.send(Err(msg));
                    on_level(0.0);
                    return;
                };
                let config = match device.default_input_config() {
                    Ok(c) => c,
                    Err(e) => {
                        let msg = format!("Failed reading microphone audio format: {e}");
                        *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                };
                let sr = config.sample_rate();
                *rate_holder.lock().unwrap_or_else(|e| e.into_inner()) = sr;
                let max_samples = (sr as usize).saturating_mul(MAX_RECORDING_SECONDS);
                let warn_samples = (sr as usize).saturating_mul(RECORDING_WARN_SECONDS);
                let channels = config.channels() as usize;
                let samples_cb = samples.clone();
                let level_cb = on_level.clone();
                let latest_cb = latest_level.clone();
                let active_cb = active.clone();
                let warned_cb = warned.clone();
                let err_cb_store = last_err.clone();
                let err_fn = move |e| {
                    *err_cb_store.lock().unwrap_or_else(|x| x.into_inner()) =
                        Some(format!("Microphone stream disconnected: {e}"));
                };

                let stream_res = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        config.config(),
                        move |data: &[f32], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = samples_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = mix_f32_to_mono_i16(data, channels, &mut buf, max_samples);
                            if buf.len() >= warn_samples {
                                warned_cb.store(true, Ordering::Relaxed);
                            }
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            level_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        config.config(),
                        move |data: &[i16], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = samples_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = mix_i16_to_mono_i16(data, channels, &mut buf, max_samples);
                            if buf.len() >= warn_samples {
                                warned_cb.store(true, Ordering::Relaxed);
                            }
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            level_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::U16 => device.build_input_stream(
                        config.config(),
                        move |data: &[u16], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = samples_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = convert_u16_to_mono_i16(data, channels, &mut buf, max_samples);
                            if buf.len() >= warn_samples {
                                warned_cb.store(true, Ordering::Relaxed);
                            }
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            level_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I32 => device.build_input_stream(
                        config.config(),
                        move |data: &[i32], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = samples_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = mix_i32_to_mono_i16(data, channels, &mut buf, max_samples);
                            if buf.len() >= warn_samples {
                                warned_cb.store(true, Ordering::Relaxed);
                            }
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            level_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    other => {
                        let msg = format!("Unsupported microphone PCM format: {other:?}");
                        *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                };

                let stream = match stream_res {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("Failed opening microphone stream: {e}");
                        *last_err.lock().unwrap_or_else(|x| x.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                };

                if let Err(e) = stream.play() {
                    let msg = format!("Failed starting microphone playback stream: {e}");
                    *last_err.lock().unwrap_or_else(|x| x.into_inner()) = Some(msg.clone());
                    active.store(false, Ordering::SeqCst);
                    let _ = ready_tx.send(Err(msg));
                    on_level(0.0);
                    return;
                }

                // Signal synchronous readiness to caller ONLY once audio hardware is genuinely live!
                let _ = ready_tx.send(Ok(()));

                let started = Instant::now();
                let mut speech_ms = 0u64;
                let mut silence_ms = 0u64;
                let mut auto_triggered = false;
                let mut last_speech_sample = 0;

                while active.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(ENDPOINT_POLL_MS));
                    if auto_stop_on_silence {
                        let lvl = *latest_level.lock().unwrap_or_else(|e| e.into_inner());
                        if lvl >= 0.11 {
                            speech_ms += ENDPOINT_POLL_MS;
                            silence_ms = 0;
                            last_speech_sample = samples.lock().unwrap_or_else(|e| e.into_inner()).len();
                        } else if speech_ms >= 210 {
                            silence_ms += ENDPOINT_POLL_MS;
                            let hold_ms = endpoint.lock().unwrap_or_else(|e| e.into_inner())
                                .silence_hold_ms(last_speech_sample);
                            if silence_ms >= hold_ms {
                                auto_triggered = true;
                                break;
                            }
                        } else if started.elapsed() >= Duration::from_secs(10) {
                            auto_triggered = true;
                            break;
                        }
                        if started.elapsed() >= Duration::from_secs(20) {
                            auto_triggered = true;
                            break;
                        }
                    }
                }
                drop(stream);
                on_level(0.0);
                if auto_triggered && active.load(Ordering::SeqCst) {
                    on_auto_stop();
                }
            });

            return match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => {
                    self.mic_active.store(false, Ordering::SeqCst);
                    Err(e)
                }
                Err(_) => {
                    self.mic_active.store(false, Ordering::SeqCst);
                    Err("Timed out initializing microphone input stream".to_string())
                }
            };
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (selected_mic, auto_stop_on_silence, on_auto_stop);
            self.mic_active.store(false, Ordering::SeqCst);
            on_level(0.0);
            Err("Microphone capture requires cpal audio backend".to_string())
        }
    }

    /// Start Always-On Continuous Streaming Voice Capture (Skydive Live Voice):
    /// - Keeps the microphone stream persistently live across commands AND while tasks execute.
    /// - Maintains a 220 ms pre-roll buffer so initial syllables are never clipped.
    /// - Emits incremental `Partial` WAV snapshots every ~400 ms while speaking so mid-sentence
    ///   commands (e.g. "open Chrome ... open WhatsApp ...") execute immediately WITHOUT waiting
    ///   for the end of the sentence!
    /// - Emits a final WAV once the current clause has enough trailing silence and
    ///   keeps listening without turning off the mic.
    /// - Built-in TTS echo guard + instant loud-speech barge-in (cuts off TTS when user speaks).
    pub fn start_continuous_stream<F, C>(
        &self,
        selected_mic: &str,
        on_level: F,
        on_chunk: C,
    ) -> Result<(), String>
    where
        F: Fn(f32) + Send + Sync + 'static,
        C: Fn(VoiceStreamChunk) + Send + Sync + 'static,
    {
        if self.continuous_active.load(Ordering::SeqCst) && self.mic_active.load(Ordering::SeqCst) {
            return Ok(());
        }
        // Stop any prior single-shot capture cleanly first
        if self.mic_active.load(Ordering::SeqCst) {
            let _ = self.stop_capture();
        }
        self.mic_active.store(true, Ordering::SeqCst);
        self.continuous_active.store(true, Ordering::SeqCst);
        self.buffer_warned.store(false, Ordering::SeqCst);
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let active = self.mic_active.clone();
            let continuous = self.continuous_active.clone();
            let endpoint = self.endpoint.clone();
            let tts_active = self.tts_active.clone();
            let tts_child = self.tts_child.clone();
            let rate_holder = self.sample_rate.clone();
            let last_err = self.last_error.clone();
            let on_level = Arc::new(on_level);
            let on_chunk = Arc::new(on_chunk);
            let preferred_mic = selected_mic.to_string();
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

            std::thread::spawn(move || {
                use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
                let host = cpal::default_host();
                let device = if !preferred_mic.is_empty() && preferred_mic != "default" {
                    let exact = host.input_devices().ok().and_then(|mut iter| {
                        iter.find(|d| {
                            d.description()
                                .map(|desc| desc.name() == preferred_mic)
                                .unwrap_or(false)
                        })
                    });
                    if exact.is_some() {
                        exact
                    } else {
                        let msg = format!(
                            "Selected microphone '{preferred_mic}' is unavailable; select another microphone in Settings."
                        );
                        *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        continuous.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                } else {
                    host.default_input_device()
                };

                let Some(device) = device else {
                    let msg = "No active microphone input device detected on this system.".to_string();
                    *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                    active.store(false, Ordering::SeqCst);
                    continuous.store(false, Ordering::SeqCst);
                    let _ = ready_tx.send(Err(msg));
                    on_level(0.0);
                    return;
                };
                let config = match device.default_input_config() {
                    Ok(c) => c,
                    Err(e) => {
                        let msg = format!("Failed reading microphone audio format: {e}");
                        *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        continuous.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                };
                let sr = config.sample_rate();
                *rate_holder.lock().unwrap_or_else(|e| e.into_inner()) = sr;
                let channels = config.channels() as usize;

                // Continuous ring buffer fed by audio callback; drained every 30 ms by VAD chunker
                let incoming_pcm: Arc<Mutex<Vec<i16>>> = Arc::new(Mutex::new(Vec::with_capacity((sr as usize) / 4)));
                let latest_level: Arc<Mutex<f32>> = Arc::new(Mutex::new(0.0));
                let max_incoming = (sr as usize).saturating_mul(15);

                let in_cb = incoming_pcm.clone();
                let lvl_cb = on_level.clone();
                let latest_cb = latest_level.clone();
                let active_cb = active.clone();
                let err_cb_store = last_err.clone();
                let err_fn = move |e| {
                    *err_cb_store.lock().unwrap_or_else(|x| x.into_inner()) =
                        Some(format!("Microphone stream disconnected: {e}"));
                };

                let stream_res = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        config.config(),
                        move |data: &[f32], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = in_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = mix_f32_to_mono_i16(data, channels, &mut buf, max_incoming);
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            lvl_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        config.config(),
                        move |data: &[i16], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = in_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = mix_i16_to_mono_i16(data, channels, &mut buf, max_incoming);
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            lvl_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::U16 => device.build_input_stream(
                        config.config(),
                        move |data: &[u16], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = in_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = convert_u16_to_mono_i16(data, channels, &mut buf, max_incoming);
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            lvl_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I32 => device.build_input_stream(
                        config.config(),
                        move |data: &[i32], _| {
                            if !active_cb.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut buf = in_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let lvl = mix_i32_to_mono_i16(data, channels, &mut buf, max_incoming);
                            drop(buf);
                            *latest_cb.lock().unwrap_or_else(|e| e.into_inner()) = lvl;
                            lvl_cb(lvl);
                        },
                        err_fn,
                        None,
                    ),
                    other => {
                        let msg = format!("Unsupported microphone PCM format: {other:?}");
                        *last_err.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        continuous.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                };

                let stream = match stream_res {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("Failed opening continuous microphone stream: {e}");
                        *last_err.lock().unwrap_or_else(|x| x.into_inner()) = Some(msg.clone());
                        active.store(false, Ordering::SeqCst);
                        continuous.store(false, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(msg));
                        on_level(0.0);
                        return;
                    }
                };

                if let Err(e) = stream.play() {
                    let msg = format!("Failed starting continuous microphone stream: {e}");
                    *last_err.lock().unwrap_or_else(|x| x.into_inner()) = Some(msg.clone());
                    active.store(false, Ordering::SeqCst);
                    continuous.store(false, Ordering::SeqCst);
                    let _ = ready_tx.send(Err(msg));
                    on_level(0.0);
                    return;
                }

                let _ = ready_tx.send(Ok(()));

                // Sliding pre-roll (280 ms) + adaptive noise-floor VAD + 24 s utterance window
                // so pauses/hesitations and long multi-step commands are never chopped mid-sentence!
                let pre_roll_cap = ((sr as usize) * 280) / 1000;
                let max_utt_samples = (sr as usize).saturating_mul(25);
                let mut pre_roll: Vec<i16> = Vec::with_capacity(pre_roll_cap);
                let mut utt_buf: Vec<i16> = Vec::with_capacity((sr as usize) * 6);
                let mut in_speech = false;
                let mut speech_ms = 0u64;
                let mut silence_ms = 0u64;
                let mut ambient_floor = 0.04f32;
                let mut utt_started = Instant::now();
                let mut last_partial_sent = Instant::now();
                let mut last_partial_len = 0usize;
                let mut utterance_id = 1u64;
                let mut last_speech_sample = 0;
                let mut sent_pause_partial = false;

                while active.load(Ordering::SeqCst) && continuous.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(30));
                    let fresh: Vec<i16> = {
                        let mut g = incoming_pcm.lock().unwrap_or_else(|e| e.into_inner());
                        if g.is_empty() {
                            Vec::new()
                        } else {
                            std::mem::take(&mut *g)
                        }
                    };
                    let lvl = *latest_level.lock().unwrap_or_else(|e| e.into_inner());
                    let speaking_now_tts = tts_active.load(Ordering::Relaxed);

                    // Track ambient room/fan noise floor adaptively while idle so laptop fans
                    // NEVER falsely trigger voice recording!
                    if !in_speech && !speaking_now_tts {
                        ambient_floor = (ambient_floor * 0.94 + lvl * 0.06).clamp(0.015, 0.25);
                    }

                    // TTS Echo Guard + Adaptive Ambient Margin
                    let start_thresh = if speaking_now_tts {
                        (ambient_floor + 0.24).max(0.32)
                    } else {
                        (ambient_floor + 0.09).max(0.14)
                    };
                    let cont_thresh = (ambient_floor + 0.055).max(0.10);

                    if !in_speech {
                        if lvl >= start_thresh {
                            if speaking_now_tts {
                                tts_active.store(false, Ordering::SeqCst);
                                if let Some(mut c) = tts_child
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .take()
                                {
                                    let _ = c.kill();
                                    let _ = c.wait();
                                }
                            }
                            in_speech = true;
                            endpoint.lock().unwrap_or_else(|e| e.into_inner()).begin(utterance_id);
                            sent_pause_partial = false;
                            speech_ms = 30;
                            silence_ms = 0;
                            utt_started = Instant::now();
                            last_partial_sent = Instant::now();
                            last_partial_len = 0;
                            utt_buf.clear();
                            utt_buf.extend_from_slice(&pre_roll);
                            utt_buf.extend_from_slice(&fresh);
                            last_speech_sample = utt_buf.len();
                            pre_roll.clear();
                        } else if !fresh.is_empty() {
                            pre_roll.extend_from_slice(&fresh);
                            if pre_roll.len() > pre_roll_cap {
                                let drop_n = pre_roll.len() - pre_roll_cap;
                                pre_roll.drain(..drop_n);
                            }
                        }
                    } else {
                        if !fresh.is_empty() && utt_buf.len() < max_utt_samples {
                            let rem = max_utt_samples - utt_buf.len();
                            utt_buf.extend_from_slice(&fresh[..fresh.len().min(rem)]);
                        }

                        if lvl >= cont_thresh {
                            speech_ms += 30;
                            silence_ms = 0;
                            last_speech_sample = utt_buf.len();
                            sent_pause_partial = false;
                        } else {
                            silence_ms += 30;
                        }

                        // 1. Mid-sentence LIVE PARTIAL snapshot every ~390 ms while talking
                        //    Emit RAW native-rate PCM16 so DSP runs EXACTLY ONCE in transcribe_whisper!
                        let new_samples_since_partial = utt_buf.len().saturating_sub(last_partial_len);
                        let min_delta_samples = ((sr as usize) * 270) / 1000;
                        let periodic_partial = silence_ms < 450
                            && last_partial_sent.elapsed() >= Duration::from_millis(390)
                            && new_samples_since_partial >= min_delta_samples;
                        let pause_partial = silence_ms >= 90 && !sent_pause_partial
                            && last_partial_len < last_speech_sample;
                        if speech_ms >= 210 && (periodic_partial || pause_partial) {
                            let wav = encode_wav_pcm16(&utt_buf, sr.max(8_000));
                            if has_audible_speech_wav(&wav) {
                                on_chunk(VoiceStreamChunk {
                                    utterance_id,
                                    is_final: false,
                                    wav_bytes: wav,
                                });
                                last_partial_sent = Instant::now();
                                last_partial_len = utt_buf.len();
                                sent_pause_partial = silence_ms >= 90;
                            }
                        }

                        let hold_ms = endpoint.lock().unwrap_or_else(|e| e.into_inner())
                            .silence_hold_ms(last_speech_sample);
                        let should_finalize = (speech_ms >= 210 && silence_ms >= hold_ms)
                            || utt_started.elapsed() >= Duration::from_secs(24)
                            || utt_buf.len() >= max_utt_samples;

                        if should_finalize {
                            let wav = encode_wav_pcm16(&utt_buf, sr.max(8_000));
                            if has_audible_speech_wav(&wav) {
                                on_chunk(VoiceStreamChunk {
                                    utterance_id,
                                    is_final: true,
                                    wav_bytes: wav,
                                });
                            }
                            pre_roll.clear();
                            if utt_buf.len() > pre_roll_cap {
                                pre_roll.extend_from_slice(&utt_buf[utt_buf.len() - pre_roll_cap..]);
                            }
                            utt_buf.clear();
                            in_speech = false;
                            speech_ms = 0;
                            silence_ms = 0;
                            last_partial_len = 0;
                            utterance_id = utterance_id.wrapping_add(1).max(1);
                        } else if speech_ms < 210 && silence_ms >= COMPLETE_CLAUSE_HOLD_MS {
                            utt_buf.clear();
                            utterance_id = utterance_id.wrapping_add(1).max(1);
                            in_speech = false;
                            speech_ms = 0;
                            silence_ms = 0;
                            last_partial_len = 0;
                        }
                    }
                }

                drop(stream);
                active.store(false, Ordering::SeqCst);
                continuous.store(false, Ordering::SeqCst);
                on_level(0.0);
            });

            return match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => {
                    self.mic_active.store(false, Ordering::SeqCst);
                    self.continuous_active.store(false, Ordering::SeqCst);
                    Err(e)
                }
                Err(_) => {
                    self.mic_active.store(false, Ordering::SeqCst);
                    self.continuous_active.store(false, Ordering::SeqCst);
                    Err("Timed out initializing continuous microphone stream".to_string())
                }
            };
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (selected_mic, on_chunk);
            self.mic_active.store(false, Ordering::SeqCst);
            self.continuous_active.store(false, Ordering::SeqCst);
            on_level(0.0);
            Err("Microphone capture requires cpal audio backend".to_string())
        }
    }

    /// Non-destructive live WAV snapshot while microphone capture is still active,
    /// returning RAW native-rate mono PCM16 WAV (zero pre-trimming / zero pre-gain so
    /// `preprocess_pcm16_for_stt` estimates the true noise floor in a single clean pass!).
    pub fn snapshot_wav_while_recording(&self, min_speech_ms: usize) -> Option<(Vec<u8>, usize)> {
        if !self.mic_active.load(Ordering::SeqCst) {
            return None;
        }
        let rate = (*self.sample_rate.lock().unwrap_or_else(|e| e.into_inner())).max(8_000);
        let min_samples = (rate as usize * min_speech_ms.max(250)) / 1000;
        let pcm = {
            let guard = self.samples.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() < min_samples {
                return None;
            }
            guard.clone()
        };
        let raw_len = pcm.len();
        let wav = encode_wav_pcm16(&pcm, rate);
        if !has_audible_speech_wav(&wav) {
            return None;
        }
        Some((wav, raw_len))
    }

    /// Inspect current recorded sample count and sample rate before `stop_capture` drains the buffer.
    pub fn recorded_sample_info(&self) -> (usize, u32) {
        let len = self.samples.lock().unwrap_or_else(|e| e.into_inner()).len();
        let rate = (*self.sample_rate.lock().unwrap_or_else(|e| e.into_inner())).max(8_000);
        (len, rate)
    }

    /// Stop microphone capture immediately, clear transient audio buffer (A6), and return RAW
    /// native-rate mono PCM16 WAV so `transcribe_whisper_with_confidence` performs single-pass
    /// DSP (true noise-floor estimation, single safe AGC, 16 kHz anti-aliased resampling).
    pub fn stop_capture(&self) -> Vec<u8> {
        self.mic_active.store(false, Ordering::SeqCst);
        self.continuous_active.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        let pcm = {
            let mut guard = self.samples.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        let rate = (*self.sample_rate.lock().unwrap_or_else(|e| e.into_inner())).max(8_000);
        encode_wav_pcm16(&pcm, rate)
    }

    /// Hardware microphone calibration & live end-to-end voice diagnostic (V3):
    /// Records `duration_ms` (clamped 1200..6000 ms) from the real selected microphone,
    /// measures hardware sample rate, channel layout, active capsules, ambient noise floor (dBFS),
    /// peak level (dBFS), clipping percentage, and SNR, and runs live offline Whisper transcription
    /// when audible speech is detected.
    pub async fn diagnose_microphone(
        &self,
        selected_mic: &str,
        duration_ms: u64,
        whisper_endpoint: &str,
        language: &str,
    ) -> Result<MicrophoneDiagnosticReport, String> {
        let dur_ms = duration_ms.clamp(1200, 6000);
        let preferred_mic = selected_mic.to_string();

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let (device_name, sample_rate_hz, channels, active_channels, sample_format, raw_pcm) =
            tokio::task::spawn_blocking(move || -> Result<(String, u32, usize, usize, String, Vec<i16>), String> {
                use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
                let host = cpal::default_host();
                let device = if !preferred_mic.is_empty() && preferred_mic != "default" {
                    host.input_devices()
                        .ok()
                        .and_then(|mut iter| {
                            iter.find(|d| {
                                d.description()
                                    .map(|desc| desc.name() == preferred_mic)
                                    .unwrap_or(false)
                            })
                        })
                        .ok_or_else(|| format!("Selected microphone '{preferred_mic}' not found."))?
                } else {
                    host.default_input_device()
                        .ok_or_else(|| "No active microphone device detected on this system.".to_string())?
                };

                let dev_name = device
                    .description()
                    .map(|d| d.name().to_string())
                    .unwrap_or_else(|_| "Default Microphone".to_string());
                let config = device
                    .default_input_config()
                    .map_err(|e| format!("Failed reading microphone audio format: {e}"))?;
                let sr = config.sample_rate();
                let ch = config.channels() as usize;
                let fmt_label = format!("{:?}", config.sample_format());
                let max_samples = (sr as usize).saturating_mul(10);
                let buf: Arc<Mutex<Vec<i16>>> =
                    Arc::new(Mutex::new(Vec::with_capacity((sr as usize * dur_ms as usize) / 1000 + 2048)));
                let ch_energy: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(vec![0.0; ch.max(1)]));

                let b_cb = buf.clone();
                let e_cb = ch_energy.clone();
                let err_fn = |_| {};
                let stream = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        config.config(),
                        move |data: &[f32], _| {
                            if let Ok(mut eng) = e_cb.lock() {
                                for frame in data.chunks(ch.max(1)) {
                                    for (i, &v) in frame.iter().enumerate() {
                                        if i < eng.len() {
                                            eng[i] += (v as f64) * (v as f64);
                                        }
                                    }
                                }
                            }
                            let mut g = b_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = mix_f32_to_mono_i16(data, ch, &mut g, max_samples);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        config.config(),
                        move |data: &[i16], _| {
                            if let Ok(mut eng) = e_cb.lock() {
                                for frame in data.chunks(ch.max(1)) {
                                    for (i, &v) in frame.iter().enumerate() {
                                        if i < eng.len() {
                                            let f = v as f64 / i16::MAX as f64;
                                            eng[i] += f * f;
                                        }
                                    }
                                }
                            }
                            let mut g = b_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = mix_i16_to_mono_i16(data, ch, &mut g, max_samples);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::U16 => device.build_input_stream(
                        config.config(),
                        move |data: &[u16], _| {
                            let mut g = b_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = convert_u16_to_mono_i16(data, ch, &mut g, max_samples);
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I32 => device.build_input_stream(
                        config.config(),
                        move |data: &[i32], _| {
                            let mut g = b_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = mix_i32_to_mono_i16(data, ch, &mut g, max_samples);
                        },
                        err_fn,
                        None,
                    ),
                    other => return Err(format!("Unsupported microphone format: {other:?}")),
                }
                .map_err(|e| format!("Failed opening diagnostic mic stream: {e}"))?;

                stream
                    .play()
                    .map_err(|e| format!("Failed starting diagnostic mic stream: {e}"))?;
                std::thread::sleep(Duration::from_millis(dur_ms));
                drop(stream);

                let captured = std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()));
                let active_ch = ch_energy
                    .lock()
                    .map(|eng| eng.iter().filter(|&&e| e > 1e-4).count().max(usize::from(!captured.is_empty())))
                    .unwrap_or(1);
                Ok((dev_name, sr, ch, active_ch, fmt_label, captured))
            })
            .await
            .map_err(|e| format!("Diagnostic mic worker failed: {e}"))??;

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        return Err("Hardware microphone diagnostics require cpal audio backend".to_string());

        let mut raw_peak: f32 = 0.0;
        let mut sum_sq: f64 = 0.0;
        let mut clipped_n: usize = 0;
        for &s in &raw_pcm {
            let a = (s as i32).abs();
            if a >= 32_600 {
                clipped_n += 1;
            }
            let f = a as f32 / i16::MAX as f32;
            if f > raw_peak {
                raw_peak = f;
            }
            sum_sq += (f as f64) * (f as f64);
        }
        let overall_rms = if raw_pcm.is_empty() {
            0.0f32
        } else {
            (sum_sq / raw_pcm.len() as f64).sqrt() as f32
        };
        let raw_peak_dbfs = if raw_peak > 1e-6 {
            20.0 * raw_peak.log10()
        } else {
            -96.0
        };
        let raw_noise_dbfs = if overall_rms > 1e-6 {
            20.0 * overall_rms.log10()
        } else {
            -96.0
        };
        let clipped_pct = if raw_pcm.is_empty() {
            0.0
        } else {
            (clipped_n as f32 * 100.0) / raw_pcm.len() as f32
        };

        let prep = preprocess_pcm16_for_stt(&raw_pcm, sample_rate_hz);
        let (audible_speech_detected, ambient_noise_dbfs, peak_dbfs, estimated_snr_db) =
            if let Some(ref p) = prep {
                (true, p.ambient_noise_dbfs, p.peak_dbfs, p.estimated_snr_db)
            } else {
                (false, raw_noise_dbfs, raw_peak_dbfs, 0.0)
            };

        let mut transcript = String::new();
        let mut detected_language = None;
        let mut confidence = 0.0f32;
        let mut avg_logprob = None;
        let mut no_speech_prob = None;
        let mut stt_latency_ms = None;

        if audible_speech_detected {
            let wav = encode_wav_pcm16(&raw_pcm, sample_rate_hz);
            if let Ok((txt, assess)) = self
                .transcribe_whisper_with_confidence(whisper_endpoint, wav, language)
                .await
            {
                transcript = txt;
                detected_language = assess.detected_language;
                confidence = assess.confidence;
                avg_logprob = assess.avg_logprob;
                no_speech_prob = assess.no_speech_prob;
                stt_latency_ms = Some(assess.transcription_ms);
            }
        }

        let mut recommendations = Vec::new();
        let quality_verdict = if raw_pcm.is_empty() || peak_dbfs < -65.0 {
            recommendations.push("No signal detected — verify microphone mute switch and Windows Privacy > Microphone access.".to_string());
            "No Signal"
        } else if clipped_pct > 2.0 {
            recommendations.push("Audio is clipping (>2% samples maxed out) — reduce Windows microphone input gain to 70–85%.".to_string());
            "Clipping Detected"
        } else if !audible_speech_detected {
            recommendations.push("Microphone hardware is live, but no clear speech was spoken during the test window. Speak a short command while testing.".to_string());
            "Silent / Ambient Only"
        } else if estimated_snr_db < 8.0 {
            recommendations.push("High background noise relative to voice (SNR < 8 dB) — move closer to the mic or reduce fan/ambient noise.".to_string());
            "Noisy"
        } else if confidence >= 0.72 {
            recommendations.push("Microphone signal and offline Whisper recognition are healthy and calibrated.".to_string());
            "Excellent"
        } else {
            recommendations.push("Speech detected cleanly; if phrasing looks off, select your exact language (EN / HI / TE / KN) in Voice Settings.".to_string());
            "Fair"
        }
        .to_string();

        Ok(MicrophoneDiagnosticReport {
            device_name,
            sample_rate_hz,
            channels,
            active_channels,
            sample_format,
            duration_ms: dur_ms,
            ambient_noise_dbfs,
            peak_dbfs,
            estimated_snr_db,
            clipped_pct,
            audible_speech_detected,
            transcript,
            detected_language,
            confidence,
            avg_logprob,
            no_speech_prob,
            stt_latency_ms,
            quality_verdict,
            recommendations,
        })
    }

    /// Transcribe captured WAV audio strictly via loopback `whisper.cpp` server (`127.0.0.1` only),
    /// auto-starting managed `whisper-server.exe` with `ggml-large-v3-turbo-q5_0.bin` when needed.
    pub async fn transcribe_whisper_local(
        &self,
        endpoint: &str,
        wav_bytes: Vec<u8>,
    ) -> Result<String, String> {
        self.transcribe_whisper_local_with_language(endpoint, wav_bytes, "auto")
            .await
    }

    /// Multilingual offline speech-to-text supporting **English / Indian English (`en`), Hindi /
    /// Hinglish (`hi`), Telugu (`te`), Kannada (`kn`), and automatic language detection (`auto`)**.
    /// Runs V2 DSP (85 Hz HPF + adaptive noise-floor/ZCR VAD + RMS AGC), splits long commands (>6.4 s)
    /// cleanly at silence valleys with prompt chaining, rejects Whisper noise hallucinations/loops,
    /// and applies conservative command normalization without altering intent.
    pub async fn transcribe_whisper_local_with_language(
        &self,
        endpoint: &str,
        wav_bytes: Vec<u8>,
        language: &str,
    ) -> Result<String, String> {
        let (text, _assessment) = self
            .transcribe_whisper_with_confidence(endpoint, wav_bytes, language)
            .await?;
        Ok(text)
    }

    pub async fn transcribe_whisper_with_confidence(
        &self,
        endpoint: &str,
        wav_bytes: Vec<u8>,
        language: &str,
    ) -> Result<(String, VoiceConfidenceAssessment), String> {
        self.transcribe_whisper_with_confidence_cancellable(endpoint, wav_bytes, language, None)
            .await
    }

    /// Cancellable V3 offline speech-to-text using `response_format=verbose_json`:
    /// - Single-pass V3 DSP (85 Hz HPF + raw noise-floor VAD + clipping measurement + single AGC).
    /// - Preemptible via `cancel` so final capture or emergency stop NEVER stalls behind an
    ///   obsolete in-flight partial request.
    /// - Parses real Whisper neural `avg_logprob`, `no_speech_prob`, and `detected_language`
    ///   for genuine calibrated confidence scoring.
    pub async fn transcribe_whisper_with_confidence_cancellable(
        &self,
        endpoint: &str,
        wav_bytes: Vec<u8>,
        language: &str,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<(String, VoiceConfidenceAssessment), String> {
        let t_stt = Instant::now();
        let parsed =
            url::Url::parse(endpoint).map_err(|e| format!("Invalid whisper URL: {e}"))?;
        let host = parsed.host_str().unwrap_or("");
        if host != "127.0.0.1" && host != "localhost" && host != "::1" {
            return Err("Refused non-loopback speech-to-text endpoint".to_string());
        }
        let empty_assessment = || VoiceConfidenceAssessment {
            confidence: 0.0,
            needs_clarification: false,
            clarification_question: None,
            avg_logprob: None,
            no_speech_prob: None,
            detected_language: None,
            estimated_snr_db: 0.0,
            clipped_ratio: 0.0,
            transcription_ms: t_stt.elapsed().as_millis() as u64,
        };
        if wav_bytes.len() <= 44 {
            return Ok((String::new(), empty_assessment()));
        }

        // Single-pass V3 DSP preprocessing + adaptive noise/click VAD gate before waking Whisper!
        let (pcm_16k, est_snr_db, active_speech_ms, clipped_ratio) = if let Some((raw_pcm, sr)) =
            decode_wav_pcm16(&wav_bytes)
        {
            match preprocess_pcm16_for_stt(&raw_pcm, sr) {
                Some(prep) => (
                    prep.pcm_16k,
                    prep.estimated_snr_db,
                    prep.active_speech_ms,
                    prep.clipped_ratio,
                ),
                None => return Ok((String::new(), empty_assessment())),
            }
        } else if has_audible_speech_wav(&wav_bytes) {
            let raw_only = wav_bytes[44..]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>();
            (raw_only, 20.0, 500, 0.0)
        } else {
            return Ok((String::new(), empty_assessment()));
        };

        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Ok((String::new(), empty_assessment()));
        }

        let base_clean = endpoint
            .trim_end_matches('/')
            .trim_end_matches("/v1")
            .trim_end_matches("/inference");
        let port = parsed.port().unwrap_or(MANAGED_WHISPER_PORT);
        let lang = normalize_voice_language(language);

        // Auto-start managed local whisper-server.exe with the optimal model for `lang`
        let desired_model = Self::find_whisper_model_for_language(lang);
        let warm_managed = port == MANAGED_WHISPER_PORT
            && self.whisper_healthy.load(Ordering::Relaxed)
            && {
                let mut g = self.whisper_proc.lock().unwrap_or_else(|e| e.into_inner());
                g.as_mut()
                    .map(|p| {
                        matches!(p.child.try_wait(), Ok(None))
                            && desired_model
                                .as_ref()
                                .map(|m| *m == p.model_path)
                                .unwrap_or(true)
                    })
                    .unwrap_or(false)
            };
        if port == MANAGED_WHISPER_PORT && !warm_managed {
            self.ensure_whisper_ready_for_language(lang).await?;
        }

        let base_prompt = match lang {
            "te" => "తెలుగు మరియు English Windows desktop command: Google Chrome, YouTube, WhatsApp, Settings, Notepad, File Explorer.",
            "kn" => "ಕನ್ನಡ ಮತ್ತು English Windows desktop command: Google Chrome, YouTube, WhatsApp, Settings, Notepad, File Explorer.",
            "hi" => "Hindi, Hinglish, and English Windows voice command: Chrome open karo, Settings kholo, YouTube, WhatsApp Web, GitHub, Notepad, File Explorer, PowerShell.",
            "en" => "Windows desktop voice command: Google Chrome, Microsoft Edge, WhatsApp Web, YouTube, GitHub, DeskDive, Wikipedia, Notepad, Settings, Visual Studio Code, PowerShell, File Explorer, Ctrl+C, Ctrl+V.",
            _ => "NeuroNest Windows voice command (English, Indian English, Hindi, Hinglish, Telugu, Kannada): Google Chrome, Microsoft Edge, WhatsApp Web, YouTube, GitHub, DeskDive, Wikipedia, Notepad, Settings, Visual Studio Code, PowerShell, File Explorer, open karo, kholo, తెరువు, ತೆರೆ.",
        };

        // Split long utterances (> 4.2 s) cleanly at silence valleys so `-ac 224` (4.48 s, ~3.8x faster encoder!) NEVER truncates!
        let chunks = split_pcm16_at_silence_valleys(&pcm_16k, 16_000 * 4 + 3_200);
        let url = format!("{base_clean}/inference");
        let mut chunk_texts: Vec<String> = Vec::with_capacity(chunks.len());
        let mut rolling_prompt = base_prompt.to_string();
        let mut lp_sum = 0.0f64;
        let mut lp_count = 0usize;
        let mut max_nsp: Option<f32> = None;
        let mut min_wp: Option<f32> = None;
        let mut det_lang: Option<String> = None;
        let mut det_lang_prob: Option<f32> = None;

        for chunk_pcm in chunks {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Ok((String::new(), empty_assessment()));
            }
            let chunk_wav = encode_wav_pcm16(&chunk_pcm, 16_000);
            let boundary = "----NeuroNestWavBoundary987654";
            let mut body = Vec::with_capacity(chunk_wav.len() + 640);
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(&chunk_wav);
            body.extend_from_slice(
                format!(
                    "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\nverbose_json\r\n\
                     --{boundary}\r\nContent-Disposition: form-data; name=\"temperature\"\r\n\r\n0.0\r\n\
                     --{boundary}\r\nContent-Disposition: form-data; name=\"temperature_inc\"\r\n\r\n0.0\r\n\
                     --{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{lang}\r\n\
                     --{boundary}\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\n{rolling_prompt}\r\n\
                     --{boundary}--\r\n"
                )
                .as_bytes(),
            );

            let send_fut = self
                .http_client
                .post(&url)
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body.clone())
                .send();

            let resp_res = if let Some(tok) = cancel {
                tokio::select! {
                    biased;
                    _ = tok.cancelled() => return Ok((String::new(), empty_assessment())),
                    r = send_fut => r,
                }
            } else {
                send_fut.await
            };

            let resp = match resp_res {
                Ok(r) => r,
                Err(first_err) if port == MANAGED_WHISPER_PORT => {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return Ok((String::new(), empty_assessment()));
                    }
                    self.whisper_healthy.store(false, Ordering::SeqCst);
                    self.ensure_whisper_ready_for_language(lang).await?;
                    self.http_client
                        .post(&url)
                        .header(
                            "Content-Type",
                            format!("multipart/form-data; boundary={boundary}"),
                        )
                        .body(body)
                        .send()
                        .await
                        .map_err(|e| {
                            format!(
                                "Local whisper-server not reachable at {url}: {e} (after {first_err})"
                            )
                        })?
                }
                Err(e) => {
                    return Err(format!("Local whisper-server not reachable at {url}: {e}"));
                }
            };

            if !resp.status().is_success() {
                return Err(format!("whisper.cpp returned HTTP {}", resp.status()));
            }
            if port == MANAGED_WHISPER_PORT {
                self.whisper_healthy.store(true, Ordering::SeqCst);
            }
            let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
            let (raw_text, stats) = parse_whisper_verbose_json(&json);
            if let Some(lp) = stats.avg_logprob {
                lp_sum += lp as f64;
                lp_count += 1;
            }
            if let Some(nsp) = stats.no_speech_prob {
                max_nsp = Some(max_nsp.map_or(nsp, |cur| cur.max(nsp)));
            }
            if let Some(wp) = stats.min_word_prob {
                min_wp = Some(min_wp.map_or(wp, |cur| cur.min(wp)));
            }
            if det_lang.is_none() {
                det_lang = stats.detected_language;
                det_lang_prob = stats.detected_language_prob;
            }

            let cleaned = normalize_voice_command_transcript(&raw_text);
            if !cleaned.is_empty() && !is_likely_whisper_hallucination_or_loop(&cleaned) {
                let tail: String = cleaned
                    .split_whitespace()
                    .rev()
                    .take(12)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" ");
                rolling_prompt = format!("{base_prompt} {tail}");
                chunk_texts.push(cleaned);
            }
        }

        let stitched = normalize_voice_command_transcript(&stitch_chunk_transcripts(&chunk_texts));
        if is_likely_whisper_hallucination_or_loop(&stitched) {
            return Ok((String::new(), empty_assessment()));
        }
        let agg_stats = WhisperDecoderStats {
            avg_logprob: (lp_count > 0).then(|| (lp_sum / lp_count as f64) as f32),
            no_speech_prob: max_nsp,
            min_word_prob: min_wp,
            detected_language: det_lang,
            detected_language_prob: det_lang_prob,
        };
        let assessment = assess_voice_transcript_confidence_with_decoder(
            &stitched,
            est_snr_db,
            active_speech_ms,
            Some(&agg_stats),
            clipped_ratio,
            t_stt.elapsed().as_millis() as u64,
        );
        Ok((stitched, assessment))
    }

    /// Speak text offline using native OS speech synthesis without shell interpolation.
    pub fn speak_offline<F>(&self, text: &str, volume: f32, on_done: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        self.stop_speaking();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            on_done();
            return Ok(());
        }
        let vol = (volume.clamp(0.0, 1.0) * 100.0).round() as u32;

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const FIXED_TTS_SCRIPT: &str =
                "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Volume = [int]$env:NN_TTS_VOL; $s.Speak([string]$env:NN_TTS_TEXT);";

            let child = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", FIXED_TTS_SCRIPT])
                .env("NN_TTS_TEXT", trimmed)
                .env("NN_TTS_VOL", vol.to_string())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Failed to start offline TTS: {e}"))?;

            self.tts_active.store(true, Ordering::SeqCst);
            *self.tts_child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);

            let active = self.tts_active.clone();
            let child_slot = self.tts_child.clone();
            std::thread::spawn(move || {
                loop {
                    let finished = {
                        let mut guard = child_slot.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.as_mut() {
                            Some(c) => matches!(c.try_wait(), Ok(Some(_)) | Err(_)),
                            None => true,
                        }
                    };
                    if finished {
                        *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        active.store(false, Ordering::SeqCst);
                        on_done();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            });
            return Ok(());
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = vol;
            on_done();
            Ok(())
        }
    }

    pub fn stop_speaking(&self) {
        self.tts_active.store(false, Ordering::SeqCst);
        if let Some(mut child) = self
            .tts_child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.mic_active.store(false, Ordering::SeqCst);
        self.continuous_active.store(false, Ordering::SeqCst);
        self.stop_speaking();
        self.stop_whisper_server();
        self.samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

async fn probe_whisper_ready_with_client(client: &reqwest::Client, base_url: &str) -> bool {
    let url = format!("{}/", base_url.trim_end_matches('/'));
    match client
        .get(&url)
        .timeout(Duration::from_millis(700))
        .send()
        .await
    {
        Ok(resp) => resp.status().as_u16() < 500,
        Err(_) => false,
    }
}

pub fn encode_wav_pcm16(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let file_len = 36 + data_len;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&file_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;

    #[test]
    fn incomplete_clauses_and_uncovered_speech_use_the_long_hold() {
        for partial in ["Open Chrome and.", "Search for…", "और।", "తర్వాత", "ಮತ್ತು"] {
            assert_eq!(clause_silence_hold_ms(partial), INCOMPLETE_CLAUSE_HOLD_MS);
        }
        let endpoint = VoiceEndpoint {
            utterance_id: 1,
            partial: Some((800, clause_silence_hold_ms("Open Chrome."))),
        };
        assert_eq!(endpoint.silence_hold_ms(800), COMPLETE_CLAUSE_HOLD_MS);
        assert_eq!(endpoint.silence_hold_ms(801), INCOMPLETE_CLAUSE_HOLD_MS);
    }

    #[test]
    fn reuse_requires_silence_and_respects_the_native_rate_and_clause_hold() {
        for rate in [16_000, 44_100, 48_000] {
            let mut audio = vec![600; 800];
            audio.resize(800 + rate as usize, 0);
            let wav = encode_wav_pcm16(&audio, rate);
            assert!(!can_reuse_captured_partial(&wav, 800, "Open Chrome"));
            assert!(can_reuse_captured_partial(&wav, 800, "Open Chrome and"));
            audio[801] = 1;
            let wav = encode_wav_pcm16(&audio, rate);
            assert!(!can_reuse_captured_partial(&wav, 800, "Open Chrome and"));
            assert!(can_reuse_captured_partial(&wav, 802, "Open Chrome and"));
            assert!(!can_reuse_captured_partial(&wav, audio.len() + 1, "Open Chrome and"));
        }
    }

    #[test]
    fn whisper_language_metadata_is_optional() {
        for (response, expected_language) in [
            (serde_json::json!({"text": "Open Chrome", "detected_language": "en"}), Some("en")),
            (serde_json::json!({"text": "Open Chrome", "language": "en"}), Some("en")),
            (serde_json::json!({"text": "Open Chrome"}), None),
        ] {
            let (text, stats) = parse_whisper_verbose_json(&response);
            assert_eq!(text, "Open Chrome");
            assert_eq!(stats.detected_language.as_deref(), expected_language);
        }
    }
}
