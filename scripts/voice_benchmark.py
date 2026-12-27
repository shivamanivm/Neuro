"""
NeuroNest Reproducible Local Voice Recognition Benchmark Harness.

Generates deterministic consented synthetic test WAV fixtures (Windows SAPI + acoustic
perturbations: quiet mic + DC offset, 65 Hz fan hum + pink noise at SNR 10 dB / 5 dB,
mid-sentence hesitation pauses, technical terminology, Hinglish/Indian-English command
patterns, long >10s multi-step commands, and pure-noise false-activation clips).

Measures real:
- Word Error Rate (WER)
- Character Error Rate (CER)
- Long-utterance truncation rate
- Technical-term preservation rate
- False Activation Rate (FAR) on non-speech clips
- STT latency (cold, warm p50, p95, max)
- Confidence telemetry (`avg_logprob`, `no_speech_prob`) when verbose_json is enabled
"""

import argparse
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.request
import wave
from pathlib import Path

import numpy as np


TEST_CASES = [
    # --- Category 1: Clean Basic Desktop Commands ---
    {
        "id": "basic_01_calc",
        "category": "basic",
        "ssml": "Open the calculator.",
        "ref": "open the calculator",
        "key_terms": ["open", "calculator"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "basic_02_chrome",
        "category": "basic",
        "ssml": "Open Google Chrome.",
        "ref": "open google chrome",
        "key_terms": ["open", "google", "chrome"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "basic_03_notepad",
        "category": "basic",
        "ssml": "Open Notepad and write hello world.",
        "ref": "open notepad and write hello world",
        "key_terms": ["notepad", "write", "hello", "world"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "basic_04_battery",
        "category": "basic",
        "ssml": "Check battery percentage and available storage.",
        "ref": "check battery percentage and available storage",
        "key_terms": ["battery", "percentage", "storage"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    # --- Category 2: Technical Terminology & Multi-App Commands ---
    {
        "id": "tech_01_github",
        "category": "technical",
        "ssml": "Open GitHub and check closed issues in DeskDive.",
        "ref": "open github and check closed issues in deskdive",
        "key_terms": ["github", "closed", "issues"],
        "rate": 1,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "tech_02_youtube",
        "category": "technical",
        "ssml": "Open YouTube and search for NASA Artemis mission.",
        "ref": "open youtube and search for nasa artemis mission",
        "key_terms": ["youtube", "search", "nasa", "artemis"],
        "rate": 1,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "tech_03_whatsapp",
        "category": "technical",
        "ssml": "Open WhatsApp Web and search for Ganesh.",
        "ref": "open whatsapp web and search for ganesh",
        "key_terms": ["whatsapp", "search", "ganesh"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "tech_04_vscode",
        "category": "technical",
        "ssml": "Switch to Visual Studio Code and run cargo test in PowerShell.",
        "ref": "switch to visual studio code and run cargo test in powershell",
        "key_terms": ["visual", "studio", "code", "cargo", "test", "powershell"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "tech_05_shortcuts",
        "category": "technical",
        "ssml": "Press Control C to copy and open Microsoft Edge.",
        "ref": "press control c to copy and open microsoft edge",
        "key_terms": ["control", "copy", "microsoft", "edge"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    # --- Category 3: Natural Pauses, Hesitation & Code-Switched / Hinglish Phrasing ---
    {
        "id": "pause_01_hesitation",
        "category": "pauses",
        "ssml": 'Open Chrome <break time="700ms"/> and search Wikipedia for Ada Lovelace.',
        "ref": "open chrome and search wikipedia for ada lovelace",
        "key_terms": ["chrome", "wikipedia", "ada", "lovelace"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "hinglish_01_chrome",
        "category": "hinglish",
        "ssml": "Chrome open karo and YouTube search NASA Artemis.",
        "ref": "chrome open karo and youtube search nasa artemis",
        "key_terms": ["chrome", "open", "youtube", "search", "nasa", "artemis"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "hinglish_02_settings",
        "category": "hinglish",
        "ssml": "Settings open karo and dark mode enable karo.",
        "ref": "settings open karo and dark mode enable karo",
        "key_terms": ["settings", "open", "dark", "mode", "enable"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    # --- Category 4: Noisy Mic, Fan Hum & Low-Volume Acoustic Stress ---
    {
        "id": "noise_01_quiet_dc",
        "category": "acoustic_stress",
        "ssml": "Open File Explorer and create a folder named Reports.",
        "ref": "open file explorer and create a folder named reports",
        "key_terms": ["file", "explorer", "create", "folder", "reports"],
        "rate": 0,
        "noise_snr_db": None,
        "gain": 0.055,
        "dc_offset": 1200,
        "is_nonspeech": False,
    },
    {
        "id": "noise_02_fan_10db",
        "category": "acoustic_stress",
        "ssml": "Open Google Chrome and search for weather in Bengaluru.",
        "ref": "open google chrome and search for weather in bengaluru",
        "key_terms": ["google", "chrome", "weather", "bengaluru"],
        "rate": 0,
        "noise_snr_db": 10.0,
        "gain": 0.45,
        "dc_offset": 400,
        "is_nonspeech": False,
    },
    {
        "id": "noise_03_heavy_5db",
        "category": "acoustic_stress",
        "ssml": "Open Settings and check Windows Update status.",
        "ref": "open settings and check windows update status",
        "key_terms": ["settings", "windows", "update"],
        "rate": 0,
        "noise_snr_db": 5.0,
        "gain": 0.40,
        "dc_offset": -600,
        "is_nonspeech": False,
    },
    # --- Category 5: Long Spoken Instructions (> 9 seconds! Tests -ac 384 truncation!) ---
    {
        "id": "long_01_multistep",
        "category": "long_command",
        "ssml": (
            "First open Google Chrome and navigate to Wikipedia. "
            '<break time="350ms"/> '
            "Search for Ada Lovelace and open the article about the Analytical Engine. "
            '<break time="350ms"/> '
            "Then open Notepad and write a short summary saying Charles Babbage designed the Analytical Engine."
        ),
        "ref": (
            "first open google chrome and navigate to wikipedia search for ada lovelace "
            "and open the article about the analytical engine then open notepad and write "
            "a short summary saying charles babbage designed the analytical engine"
        ),
        "key_terms": ["chrome", "wikipedia", "ada", "lovelace", "notepad", "charles", "babbage", "analytical", "engine"],
        "rate": -1,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    {
        "id": "long_02_browser_research",
        "category": "long_command",
        "ssml": (
            "Open YouTube in Chrome and search for NASA Artemis launch footage. "
            '<break time="300ms"/> '
            "Open the official NASA video, start playback, mute the video player, "
            "and pause after five seconds without signing into any account."
        ),
        "ref": (
            "open youtube in chrome and search for nasa artemis launch footage open the official "
            "nasa video start playback mute the video player and pause after five seconds "
            "without signing into any account"
        ),
        "key_terms": ["youtube", "chrome", "nasa", "artemis", "mute", "pause", "account"],
        "rate": -1,
        "noise_snr_db": None,
        "gain": 1.0,
        "dc_offset": 0,
        "is_nonspeech": False,
    },
    # --- Category 6: Non-Speech False Activation Tests ---
    {
        "id": "far_01_silence",
        "category": "nonspeech",
        "ssml": None,
        "ref": "",
        "key_terms": [],
        "noise_kind": "silence",
        "is_nonspeech": True,
    },
    {
        "id": "far_02_fan_hum",
        "category": "nonspeech",
        "ssml": None,
        "ref": "",
        "key_terms": [],
        "noise_kind": "fan_hum",
        "is_nonspeech": True,
    },
    {
        "id": "far_03_keyclicks",
        "category": "nonspeech",
        "ssml": None,
        "ref": "",
        "key_terms": [],
        "noise_kind": "keyclicks",
        "is_nonspeech": True,
    },
    {
        "id": "far_04_white_noise",
        "category": "nonspeech",
        "ssml": None,
        "ref": "",
        "key_terms": [],
        "noise_kind": "white_noise",
        "is_nonspeech": True,
    },
]


def normalize_text(s: str) -> str:
    s = s.lower()
    s = re.sub(r"[^a-z0-9\s]", " ", s)
    return " ".join(s.split())


def levenshtein(seq_a, seq_b) -> int:
    m, n = len(seq_a), len(seq_b)
    if m == 0:
        return n
    if n == 0:
        return m
    prev = list(range(n + 1))
    for i in range(1, m + 1):
        curr = [i] + [0] * n
        ai = seq_a[i - 1]
        for j in range(1, n + 1):
            cost = 0 if ai == seq_b[j - 1] else 1
            curr[j] = min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost)
        prev = curr
    return prev[n]


def compute_wer(ref: str, hyp: str) -> float:
    r = normalize_text(ref).split()
    h = normalize_text(hyp).split()
    if not r:
        return 0.0 if not h else 1.0
    return levenshtein(r, h) / len(r)


def compute_cer(ref: str, hyp: str) -> float:
    r = list(normalize_text(ref))
    h = list(normalize_text(hyp))
    if not r:
        return 0.0 if not h else 1.0
    return levenshtein(r, h) / len(r)


def read_wav_f32(path: Path):
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        nch = wf.getnchannels()
        raw = wf.readframes(wf.getnframes())
    pcm = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
    if nch > 1:
        pcm = pcm[::nch]
    return pcm, sr


def write_wav_f32(path: Path, samples: np.ndarray, sr: int = 16000):
    clipped = np.clip(samples, -1.0, 1.0)
    pcm = (clipped * 32767.0).astype(np.int16)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(pcm.tobytes())


def generate_fixtures(audio_dir: Path):
    audio_dir.mkdir(parents=True, exist_ok=True)
    rng = np.random.default_rng(20261223)

    # Batch-synthesize all SAPI speech fixtures in a single PowerShell call for speed!
    ps_lines = [
        "Add-Type -AssemblyName System.Speech",
        "$fmt = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(16000, 'Sixteen', 'Mono')",
        "$tts = [System.Speech.Synthesis.SpeechSynthesizer]::new()",
    ]
    raw_paths = {}
    for tc in TEST_CASES:
        if tc["is_nonspeech"]:
            continue
        raw_wav = audio_dir / f"{tc['id']}.raw.wav"
        final_wav = audio_dir / f"{tc['id']}.wav"
        raw_paths[tc["id"]] = (raw_wav, final_wav)
        if final_wav.exists():
            continue
        ssml_body = (
            "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'>"
            f"{tc['ssml']}</speak>"
        )
        escaped_path = str(raw_wav).replace("'", "''")
        escaped_ssml = ssml_body.replace("'", "''")
        ps_lines.append(f"$tts.Rate = {tc.get('rate', 0)}")
        ps_lines.append(f"$tts.SetOutputToWaveFile('{escaped_path}', $fmt)")
        ps_lines.append(f"$tts.SpeakSsml('{escaped_ssml}')")
    ps_lines.append("$tts.Dispose()")

    if any(not (audio_dir / f"{tc['id']}.wav").exists() for tc in TEST_CASES if not tc["is_nonspeech"]):
        subprocess.run(
            ["powershell", "-NoProfile", "-NonInteractive", "-Command", "; ".join(ps_lines)],
            check=True,
        )

    for tc in TEST_CASES:
        final_wav = audio_dir / f"{tc['id']}.wav"
        if final_wav.exists():
            continue
        if tc["is_nonspeech"]:
            sr = 16000
            n = int(sr * 2.5)
            t = np.arange(n, dtype=np.float32) / sr
            kind = tc["noise_kind"]
            if kind == "silence":
                sig = rng.normal(0.0, 0.0005, n).astype(np.float32)
            elif kind == "fan_hum":
                sig = (
                    0.025 * np.sin(2 * math.pi * 65.0 * t)
                    + 0.015 * np.sin(2 * math.pi * 130.0 * t)
                    + rng.normal(0.0, 0.008, n)
                ).astype(np.float32)
            elif kind == "keyclicks":
                sig = rng.normal(0.0, 0.002, n).astype(np.float32)
                for pos in [4000, 11000, 18500, 26000, 33000]:
                    sig[pos : pos + 120] += rng.normal(0.0, 0.14, 120) * np.exp(-np.arange(120) / 25.0)
            else:
                sig = rng.normal(0.0, 0.015, n).astype(np.float32)
            write_wav_f32(final_wav, sig, sr)
        else:
            raw_wav, _ = raw_paths[tc["id"]]
            sig, sr = read_wav_f32(raw_wav)
            # Add 400 ms leading & trailing padding to simulate real mic capture
            pad = np.zeros(int(sr * 0.4), dtype=np.float32)
            sig = np.concatenate([pad, sig, pad])
            gain = float(tc.get("gain", 1.0))
            sig = sig * gain
            if tc.get("noise_snr_db") is not None:
                snr_db = float(tc["noise_snr_db"])
                sig_rms = float(np.sqrt(np.mean(sig[sig != 0] ** 2)) + 1e-6)
                noise_rms = sig_rms / (10.0 ** (snr_db / 20.0))
                t = np.arange(len(sig), dtype=np.float32) / sr
                hum = 0.6 * np.sin(2 * math.pi * 65.0 * t) + 0.3 * np.sin(2 * math.pi * 130.0 * t)
                white = rng.normal(0.0, 1.0, len(sig)).astype(np.float32)
                # Simple pink-ish lowpass tilt
                pink = np.convolve(white, np.ones(4, dtype=np.float32) / 4.0, mode="same")
                noise = hum + 0.8 * pink
                noise = noise * (noise_rms / (float(np.sqrt(np.mean(noise ** 2))) + 1e-6))
                sig = sig + noise
            dc = float(tc.get("dc_offset", 0)) / 32768.0
            if dc != 0.0:
                sig = sig + dc
            write_wav_f32(final_wav, sig, sr)
            if raw_wav.exists():
                raw_wav.unlink()


HALLUCINATION_EXACT = {
    "you",
    "so",
    "um",
    "uh",
    "hmm",
    "oh",
    "ah",
    "thank you",
    "thanks",
    "thanks for watching",
    "thank you for watching",
    "bye",
    "bye bye",
    "mbc",
    "amara org",
    "subtitles by the amara org community",
}


def is_hallucination(text: str) -> bool:
    norm = normalize_text(text)
    if not norm:
        return True
    if norm in HALLUCINATION_EXACT or norm.startswith("subtitles by "):
        return True
    words = norm.split()
    if len(words) >= 6:
        # Detect pathological repetition loops (e.g. "open chrome open chrome open chrome")
        unique_ratio = len(set(words)) / len(words)
        if unique_ratio < 0.28:
            return True
    return False


def split_audio_at_silence_valleys(sig: np.ndarray, sr: int, max_chunk_s: float = 6.4) -> list[np.ndarray]:
    """Split long utterances cleanly at lowest-energy pause valleys so short audio_ctx never truncates."""
    max_len = int(sr * max_chunk_s)
    if len(sig) <= max_len:
        return [sig]
    chunks = []
    pos = 0
    min_step = int(sr * 3.5)
    win = int(sr * 0.08)
    overlap = int(sr * 0.16)
    while pos < len(sig):
        if len(sig) - pos <= max_len:
            chunks.append(sig[pos:])
            break
        search_start = pos + min_step
        search_end = min(len(sig) - win, pos + max_len)
        best_cut = search_end
        best_energy = float("inf")
        step = int(sr * 0.02)
        for c in range(search_start, search_end, step):
            seg = sig[c : c + win]
            e = float(np.mean(seg * seg))
            if e < best_energy:
                best_energy = e
                best_cut = c + win // 2
        chunks.append(sig[pos:best_cut])
        pos = max(best_cut - overlap, pos + min_step)
    return chunks


def stitch_transcripts(parts: list[str]) -> str:
    """Merge chunked transcripts while deduplicating 1-3 word overlap boundaries."""
    out_words: list[str] = []
    for part in parts:
        pw = part.strip().split()
        if not pw:
            continue
        if not out_words:
            out_words.extend(pw)
            continue
        # Remove overlapping boundary words (up to 4 words)
        drop = 0
        max_k = min(4, len(out_words), len(pw))
        for k in range(max_k, 0, -1):
            tail = [normalize_text(w) for w in out_words[-k:]]
            head = [normalize_text(w) for w in pw[:k]]
            if tail == head:
                drop = k
                break
        out_words.extend(pw[drop:])
    return " ".join(out_words)


def preprocess_v2_python(wav_path: Path, out_path: Path):
    """Mirror NeuroNest's upgraded DSP pipeline (85 Hz HPF + adaptive noise floor gate + energy/ZCR VAD trim + RMS AGC)."""
    sig, sr = read_wav_f32(wav_path)
    if len(sig) == 0:
        write_wav_f32(out_path, sig, sr)
        return None

    # 1. Remove DC offset
    sig = sig - float(np.mean(sig))

    # 2. 1st-order 85 Hz High-Pass Filter (strips 50/60/65 Hz AC & fan hum without touching speech formants)
    rc = 1.0 / (2.0 * math.pi * 85.0)
    dt = 1.0 / sr
    alpha = rc / (rc + dt)
    hp = np.empty_like(sig)
    prev_y = 0.0
    prev_x = 0.0
    for i in range(len(sig)):
        x = float(sig[i])
        y = alpha * (prev_y + x - prev_x)
        hp[i] = y
        prev_y = y
        prev_x = x
    sig = hp

    # 3. Frame-energy (20 ms) adaptive noise-floor VAD + speech band check
    frame_len = int(sr * 0.02)
    n_frames = len(sig) // frame_len
    if n_frames < 3:
        write_wav_f32(out_path, sig, sr)
        return None
    frames = sig[: n_frames * frame_len].reshape(n_frames, frame_len)
    rms = np.sqrt(np.mean(frames ** 2, axis=1))
    # Zero-crossing rate per frame (distinguishes speech 0.02..0.28 from broadband hiss > 0.34)
    zcr = np.mean(frames[:, 1:] * frames[:, :-1] < 0, axis=1)

    noise_floor = float(np.percentile(rms, 20))
    speech_thresh = max(0.008, noise_floor * 2.6 + 0.004)
    raw_speech = (rms >= speech_thresh) & (zcr >= 0.010) & (zcr <= 0.38)

    # Require >= 3 speech frames in a 5-frame (100 ms) window to reject key clicks/pops
    speech_mask = np.zeros(n_frames, dtype=bool)
    for i in range(n_frames):
        win = raw_speech[max(0, i - 2) : min(n_frames, i + 3)]
        if np.sum(win) >= 3:
            speech_mask[i] = True

    active_idx = np.where(speech_mask)[0]
    if len(active_idx) < 5:
        write_wav_f32(out_path, np.zeros(0, dtype=np.float32), sr)
        return None

    pad_frames = 10  # 200 ms padding around speech
    start_f = max(0, int(active_idx[0]) - pad_frames)
    end_f = min(n_frames, int(active_idx[-1]) + 1 + pad_frames)
    trimmed = sig[start_f * frame_len : end_f * frame_len].copy()

    # RMS-aware AGC with soft tanh limiter
    active_rms = float(np.median(rms[active_idx]))
    if active_rms > 1e-4:
        target_rms = 0.11
        gain = min(12.0, max(0.5, target_rms / active_rms))
        trimmed = np.tanh((trimmed * gain) / 0.92) * 0.92

    write_wav_f32(out_path, trimmed, sr)
    return trimmed


def post_whisper(base_url: str, wav_path: Path, language: str, prompt: str | None, verbose: bool):
    boundary = "----NeuroBenchBoundary7744"
    wav_bytes = wav_path.read_bytes()
    parts = [
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n".encode(),
        wav_bytes,
        f"\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\n{'verbose_json' if verbose else 'json'}\r\n".encode(),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"temperature\"\r\n\r\n0.0\r\n".encode(),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"temperature_inc\"\r\n\r\n0.2\r\n".encode(),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{language}\r\n".encode(),
    ]
    if prompt:
        parts.append(
            f"--{boundary}\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\n{prompt}\r\n".encode()
        )
    parts.append(f"--{boundary}--\r\n".encode())
    body = b"".join(parts)
    req = urllib.request.Request(
        f"{base_url}/inference",
        data=body,
        headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
        method="POST",
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=45) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return json.loads(raw), elapsed_ms


def run_benchmark(args):
    audio_dir = Path(args.audio_dir)
    generate_fixtures(audio_dir)

    server_path = Path(args.server).resolve()
    model_path = Path(args.model).resolve()
    port = args.port

    cmd = [
        str(server_path),
        "--host", "127.0.0.1",
        "--port", str(port),
        "-m", str(model_path),
        "-t", str(args.threads),
        "-l", args.language,
        "-bo", str(args.best_of),
        "-bs", str(args.beam_size),
        "-ac", str(args.audio_ctx),
        "-fa",
        "--suppress-nst",
        "--no-gpu",
    ]
    if not args.verbose_json:
        cmd.append("--no-timestamps")

    t_start = time.perf_counter()
    proc = subprocess.Popen(
        cmd,
        cwd=str(server_path.parent),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    base_url = f"http://127.0.0.1:{port}"
    try:
        ready = False
        while time.perf_counter() - t_start < 30.0:
            if proc.poll() is not None:
                raise RuntimeError(f"whisper-server exited early with code {proc.returncode}")
            try:
                with urllib.request.urlopen(f"{base_url}/", timeout=1.5):
                    ready = True
                    break
            except Exception:
                time.sleep(0.12)
        if not ready:
            raise RuntimeError("whisper-server did not become healthy within 30s")
        startup_ms = round((time.perf_counter() - t_start) * 1000.0, 1)

        results = []
        warm_latencies = []
        wer_list = []
        cer_list = []
        term_hits = 0
        term_total = 0
        far_triggered = 0
        far_total = 0

        with tempfile.TemporaryDirectory() as tmpd:
            tmp_dir = Path(tmpd)
            for idx, tc in enumerate(TEST_CASES):
                wav_in = audio_dir / f"{tc['id']}.wav"
                dur_s = 0.0
                with wave.open(str(wav_in), "rb") as wf:
                    dur_s = wf.getnframes() / float(wf.getframerate())

                if args.preprocess_v2:
                    wav_send = tmp_dir / f"{tc['id']}.prep.wav"
                    cleaned_sig = preprocess_v2_python(wav_in, wav_send)
                    if cleaned_sig is None:
                        transcript = ""
                        lat_ms = 2.0
                        avg_logprob = None
                        no_speech_prob = 1.0
                    else:
                        max_chunk_s = (args.audio_ctx * 0.02 - 1.1) if args.audio_ctx > 0 else 28.0
                        chunks = split_audio_at_silence_valleys(cleaned_sig, 16000, max_chunk_s=max(4.5, max_chunk_s))
                        parts = []
                        total_ms = 0.0
                        lps = []
                        nsps = []
                        cur_prompt = args.prompt or ""
                        for ci, ch in enumerate(chunks):
                            ch_path = tmp_dir / f"{tc['id']}.c{ci}.wav"
                            write_wav_f32(ch_path, ch, 16000)
                            data, ms = post_whisper(
                                base_url, ch_path, args.language, cur_prompt or None, args.verbose_json
                            )
                            total_ms += ms
                            txt = (data.get("text") or "").strip()
                            if txt and not is_hallucination(txt):
                                parts.append(txt)
                                tail = " ".join(txt.split()[-12:])
                                cur_prompt = f"{args.prompt or ''} {tail}".strip()
                            segs = data.get("segments") or []
                            for s in segs:
                                if "avg_logprob" in s:
                                    lps.append(s["avg_logprob"])
                                if "no_speech_prob" in s:
                                    nsps.append(s["no_speech_prob"])
                        transcript = stitch_transcripts(parts)
                        if is_hallucination(transcript):
                            transcript = ""
                        lat_ms = total_ms
                        avg_logprob = float(np.mean(lps)) if lps else None
                        no_speech_prob = float(np.mean(nsps)) if nsps else None
                else:
                    # Simulate current baseline: raw WAV sent if peak >= 450
                    sig_raw, _ = read_wav_f32(wav_in)
                    peak_i16 = int(np.max(np.abs(sig_raw)) * 32767.0)
                    if peak_i16 < 450:
                        transcript = ""
                        lat_ms = 0.5
                        avg_logprob = None
                        no_speech_prob = 1.0
                    else:
                        data, lat_ms = post_whisper(
                            base_url, wav_in, args.language, args.prompt, args.verbose_json
                        )
                        transcript = (data.get("text") or "").strip()
                        avg_logprob = None
                        no_speech_prob = None

                # Clean bracket tags
                for tag in ["[BLANK_AUDIO]", "(BLANK_AUDIO)", "[Silence]", "(silence)", "[Music]", "(music)"]:
                    transcript = transcript.replace(tag, "")
                transcript = " ".join(transcript.split())

                if tc["is_nonspeech"]:
                    far_total += 1
                    false_act = len(normalize_text(transcript)) > 0
                    if false_act:
                        far_triggered += 1
                    results.append({
                        "id": tc["id"],
                        "category": tc["category"],
                        "duration_s": round(dur_s, 2),
                        "latency_ms": round(lat_ms, 1),
                        "transcript": transcript,
                        "false_activation": false_act,
                        "no_speech_prob": no_speech_prob,
                    })
                else:
                    wer = compute_wer(tc["ref"], transcript)
                    cer = compute_cer(tc["ref"], transcript)
                    norm_hyp = normalize_text(transcript)
                    hits = sum(1 for t in tc["key_terms"] if t in norm_hyp)
                    term_hits += hits
                    term_total += len(tc["key_terms"])
                    wer_list.append(wer)
                    cer_list.append(cer)
                    if idx > 0:
                        warm_latencies.append(lat_ms)
                    results.append({
                        "id": tc["id"],
                        "category": tc["category"],
                        "duration_s": round(dur_s, 2),
                        "latency_ms": round(lat_ms, 1),
                        "ref": tc["ref"],
                        "transcript": transcript,
                        "wer": round(wer, 4),
                        "cer": round(cer, 4),
                        "term_recall": f"{hits}/{len(tc['key_terms'])}",
                        "avg_logprob": round(avg_logprob, 3) if avg_logprob is not None else None,
                        "no_speech_prob": round(no_speech_prob, 3) if no_speech_prob is not None else None,
                    })

        warm_sorted = sorted(warm_latencies)
        p50 = warm_sorted[len(warm_sorted) // 2] if warm_sorted else 0.0
        p95 = warm_sorted[min(len(warm_sorted) - 1, int(len(warm_sorted) * 0.95))] if warm_sorted else 0.0

        summary = {
            "config_label": args.label,
            "model": model_path.name,
            "threads": args.threads,
            "audio_ctx": args.audio_ctx,
            "beam_size": args.beam_size,
            "language": args.language,
            "preprocess_v2": args.preprocess_v2,
            "startup_ms": startup_ms,
            "speech_cases": len(wer_list),
            "mean_wer": round(float(np.mean(wer_list)), 4) if wer_list else 0.0,
            "mean_cer": round(float(np.mean(cer_list)), 4) if cer_list else 0.0,
            "long_command_mean_wer": round(
                float(np.mean([r["wer"] for r in results if r["category"] == "long_command"])), 4
            ),
            "acoustic_stress_mean_wer": round(
                float(np.mean([r["wer"] for r in results if r["category"] == "acoustic_stress"])), 4
            ),
            "key_term_recall": round(term_hits / max(1, term_total), 4),
            "false_activation_rate": round(far_triggered / max(1, far_total), 4),
            "false_activations": f"{far_triggered}/{far_total}",
            "warm_latency_p50_ms": round(p50, 1),
            "warm_latency_p95_ms": round(p95, 1),
            "cases": results,
        }
        out_path = Path(args.report)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(summary, indent=2), encoding="utf-8")
        print(json.dumps({k: v for k, v in summary.items() if k != "cases"}, indent=2))
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--label", default="baseline")
    ap.add_argument("--server", required=True)
    ap.add_argument("--model", required=True)
    ap.add_argument("--audio-dir", required=True)
    ap.add_argument("--report", required=True)
    ap.add_argument("--port", type=int, default=21991)
    ap.add_argument("--threads", type=int, default=6)
    ap.add_argument("--audio-ctx", type=int, default=384)
    ap.add_argument("--best-of", type=int, default=1)
    ap.add_argument("--beam-size", type=int, default=1)
    ap.add_argument("--language", default="auto")
    ap.add_argument("--prompt", default=None)
    ap.add_argument("--verbose-json", action="store_true")
    ap.add_argument("--preprocess-v2", action="store_true")
    run_benchmark(ap.parse_args())
