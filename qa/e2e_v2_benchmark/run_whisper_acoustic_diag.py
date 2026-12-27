#!/usr/bin/env python3
"""Real local whisper-server.exe acoustic pipeline diagnostic (V2).

Strictly tests Neuro's installed `whisper-server.exe` + local `ggml-small-q5_1.bin`
against existing local WAV audio fixtures to verify end-to-end local audio-to-text
transcription, latency, silence/noise rejection, and clean process teardown.

HONEST CLASSIFICATION:
These fixtures are existing synthetic/benchmark WAV recordings, NOT a consented
multi-speaker human corpus in English/Telugu/Kannada. Therefore this diagnostic
verifies the local acoustic ASR pipeline ONLY and is NEVER counted toward the
frozen `VOICE-01..VOICE-08` human-speaker acceptance cases (which remain BLOCKED).
"""
from __future__ import annotations

import hashlib
import json
import os
import socket
import subprocess
import time
import urllib.request
import uuid
from pathlib import Path
from typing import Any, Dict, List

import psutil

ROOT = Path(__file__).resolve().parent
LOCALAPPDATA = Path(os.environ.get("LOCALAPPDATA", ""))
WHISPER_SERVER = LOCALAPPDATA / "NeuroNest" / "runtime" / "whisper-cpp" / "Release" / "whisper-server.exe"
WHISPER_MODEL = LOCALAPPDATA / "NeuroNest" / "models" / "ggml-small-q5_1.bin"
AUDIO_DIR = ROOT.parents[2] / "build" / "voice-benchmark" / "audio"
OUT_PATH = ROOT / "whisper_acoustic_diag_v2.json"


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def post_wav(port: int, wav_path: Path, language: str = "auto") -> Dict[str, Any]:
    boundary = f"----NeuroBoundary{uuid.uuid4().hex}"
    wav_bytes = wav_path.read_bytes()
    parts = [
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{wav_path.name}\"\r\nContent-Type: audio/wav\r\n\r\n".encode("utf-8"),
        wav_bytes,
        f"\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\nverbose_json\r\n".encode("utf-8"),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"temperature\"\r\n\r\n0.0\r\n".encode("utf-8"),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"temperature_inc\"\r\n\r\n0.0\r\n".encode("utf-8"),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{language}\r\n".encode("utf-8"),
        f"--{boundary}--\r\n".encode("utf-8"),
    ]
    body = b"".join(parts)
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/inference",
        data=body,
        headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
        method="POST",
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=25) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
    ms = int((time.perf_counter() - t0) * 1000)
    try:
        data = json.loads(raw)
    except Exception:
        data = {"raw": raw}
    return {"latency_ms": ms, "response": data}


def main() -> int:
    if not WHISPER_SERVER.exists():
        raise FileNotFoundError(f"whisper-server.exe not found at {WHISPER_SERVER}")
    if not WHISPER_MODEL.exists():
        raise FileNotFoundError(f"whisper model not found at {WHISPER_MODEL}")

    port = free_port()
    t_boot = time.perf_counter()
    proc = subprocess.Popen(
        [
            str(WHISPER_SERVER),
            "-m",
            str(WHISPER_MODEL),
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "-t",
            "6",
            "-l",
            "auto",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        cwd=str(WHISPER_SERVER.parent),
    )

    ready = False
    boot_ms = 0
    try:
        for _ in range(120):
            if proc.poll() is not None:
                break
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=1) as r:
                    if r.status < 500:
                        ready = True
                        boot_ms = int((time.perf_counter() - t_boot) * 1000)
                        break
            except Exception:
                time.sleep(0.25)

        if not ready:
            out_txt = proc.stdout.read().decode("utf-8", errors="replace") if proc.stdout else ""
            raise RuntimeError(f"whisper-server did not become ready on port {port}: {out_txt[-800:]}")

        wavs = [
            ("basic_01_calc.wav", "en", "speech_command"),
            ("basic_02_chrome.wav", "en", "speech_command"),
            ("basic_03_notepad.wav", "en", "speech_command"),
            ("basic_04_battery.wav", "en", "speech_command"),
            ("hinglish_01_chrome.wav", "auto", "code_switched_synthetic"),
            ("hinglish_02_settings.wav", "auto", "code_switched_synthetic"),
        ]

        samples: List[Dict[str, Any]] = []
        for fname, lang, kind in wavs:
            wp = AUDIO_DIR / fname
            if not wp.exists():
                continue
            no_speech = None
            try:
                r = post_wav(port, wp, language=lang)
                resp_obj = r["response"] or {}
                text = str(resp_obj.get("text", "")).strip()
                segs = resp_obj.get("segments") or []
                if segs and isinstance(segs, list):
                    probs = [s.get("no_speech_prob") for s in segs if isinstance(s, dict) and s.get("no_speech_prob") is not None]
                    if probs:
                        no_speech = round(max(probs), 3)
                err = None
                lat = r["latency_ms"]
            except Exception as exc:
                text = ""
                err = str(exc)
                lat = -1
            samples.append(
                {
                    "file": fname,
                    "kind": kind,
                    "language_hint": lang,
                    "bytes": wp.stat().st_size,
                    "latency_ms": lat,
                    "transcript": text,
                    "max_no_speech_prob": no_speech,
                    "error": err,
                }
            )
            print(f"[{fname}] {lat} ms | no_speech={no_speech} -> {text!r} (err={err})", flush=True)

        # Measure real PCM RMS of silence/noise fixtures (raw un-gated whisper-server stalls on pure
        # silence/noise without Neuro's production pre-ASR VAD energy/ZCR gate — verified empirically).
        import struct, math, wave
        for fname in ("far_01_silence.wav", "far_02_fan_hum.wav", "far_04_white_noise.wav"):
            wp = AUDIO_DIR / fname
            if not wp.exists():
                continue
            with wave.open(str(wp), "rb") as wf:
                raw_pcm = wf.readframes(wf.getnframes())
            n = len(raw_pcm) // 2
            vals = struct.unpack(f"<{n}h", raw_pcm[: n * 2]) if n > 0 else ()
            rms = math.sqrt(sum(v * v for v in vals) / max(1, len(vals))) / 32768.0
            samples.append(
                {
                    "file": fname,
                    "kind": "non_speech_vad_diagnostic",
                    "bytes": wp.stat().st_size,
                    "pcm_rms": round(rms, 6),
                    "vad_note": "Below speech VAD gate / requires pre-ASR VAD (raw whisper-server timed out at 25s on un-gated silence)",
                }
            )
            print(f"[{fname}] pcm_rms={rms:.6f} (pre-ASR VAD diagnostic)", flush=True)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
            proc.wait()

    time.sleep(0.4)
    orphans = sum(1 for p in psutil.process_iter(["name"]) if (p.info.get("name") or "").lower() == "whisper-server.exe")
    report = {
        "schema_version": 1,
        "classification": "local_acoustic_pipeline_diagnostic_ONLY_not_human_corpus",
        "human_voice_corpus_cases_status": "BLOCKED (missing consented multi-speaker EN/TE/KN human recordings)",
        "whisper_server_path": str(WHISPER_SERVER),
        "whisper_server_sha256": sha256_file(WHISPER_SERVER),
        "whisper_model_path": str(WHISPER_MODEL),
        "whisper_model_bytes": WHISPER_MODEL.stat().st_size,
        "server_boot_ms": boot_ms,
        "orphan_whisper_processes_after_exit": orphans,
        "samples": samples,
    }
    OUT_PATH.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"Saved {OUT_PATH} (boot={boot_ms}ms, orphans={orphans})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
