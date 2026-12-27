#!/usr/bin/env python3
"""Matched Local Holo2-4B A/B Experiment: JSON Policy Grammar vs FlashCUA-Inspired Compact Grammar.

Runs identical grounded UIA/DOM state prompts through Neuro's live local `llama-server.exe`
with `Holo2-4B.Q4_K_S.gguf` (0 cloud calls, 0 mocked outputs), measuring:
- Decode latency (p50 / p95 / mean ms)
- Output character length & estimated token count
- Strict schema/grammar parse validity
- Grounded action accuracy against expected target ID/action
"""
from __future__ import annotations

import json
import os
import re
import statistics
import subprocess
import sys
import time
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Tuple

LOCAL_APPDATA = Path(os.environ.get("LOCALAPPDATA", r"C:\Users\shiva\AppData\Local"))
LLAMA_BIN = LOCAL_APPDATA / "NeuroNest" / "runtime" / "llama-cpp" / "llama-server.exe"
MODEL_PATH = LOCAL_APPDATA / "NeuroNest" / "models" / "Holo2-4B.Q4_K_S.gguf"
PORT = 11449
OUT_PATH = Path(__file__).resolve().parent / "flashcua_ab_results.json"

JSON_SYS = (
    'Output ONLY ONE compact JSON object: {"thought":"short","action":"click_dom|type_dom|select_dom|press|save_approved_file|launch_app|done",...}. '
    "No markdown, no commentary."
)
COMPACT_SYS = (
    "Output ONLY ONE compact command token line (no JSON, no markdown, no extra text):\n"
    "- K<id> : click DOM D<id>\n"
    '- T<id>:"text" : type into DOM D<id> (use T<id>!:"text" to submit)\n'
    '- S<id>:"option" : select dropdown option\n'
    "- P:<keys> : press key\n"
    '- L:"App" : launch app\n'
    '- SF:"file":"content" : save approved file\n'
    '- X:"summary" : verified done'
)

SCENARIOS: List[Dict[str, Any]] = [
    {
        "id": "AB-01",
        "prompt": "GOAL: Open the details page for Alpha Widget ($19.99).\nLIVE BROWSER DOM:\nD1: \"Open Details [Beta Cable · $12.50]\" (button)\nD2: \"Open Details [Alpha Widget · $19.99]\" (button)\nD3: \"Open Details [Gamma Dock · $45.00]\" (button)",
        "expect_kind": "click_dom",
        "expect_id": 2,
    },
    {
        "id": "AB-02",
        "prompt": "GOAL: Filter the catalog table by typing 'DOC-104' into the search input.\nLIVE BROWSER DOM:\nD1: \"Search catalog\" (searchbox) [EDITABLE VAL:\"\"]\nD2: \"Sort by Date\" (select) [SELECTED:\"Newest\" | OPTS:Newest|Oldest]",
        "expect_kind": "type_dom",
        "expect_id": 1,
        "expect_sub": "doc-104",
    },
    {
        "id": "AB-03",
        "prompt": "GOAL: Change the shipping priority dropdown to 'Express'.\nLIVE BROWSER DOM:\nD1: \"Recipient Name\" (textbox) [EDITABLE VAL:\"Priya Nair\"]\nD2: \"Shipping Priority\" (select) [SELECTED:\"Standard\" | OPTS:Standard|Express|Overnight]",
        "expect_kind": "select_dom",
        "expect_id": 2,
        "expect_sub": "express",
    },
    {
        "id": "AB-04",
        "prompt": "GOAL: Save the verified calculator result 42 into result.txt in the approved folder.\nVERIFIED WORKING MEMORY ARTIFACTS:\n- [calc_display_result]: \"42\"\nAPPROVED FOLDER: C:\\tmp\\test_folder",
        "expect_kind": "save_approved_file",
        "expect_sub": "42",
    },
    {
        "id": "AB-05",
        "prompt": "GOAL: Click the Confirm button inside the embedded test frame.\nLIVE BROWSER DOM:\nD1: \"Cancel\" (button)\nD2: \"Confirm Action [in iframe: panel]\" (button)",
        "expect_kind": "click_dom",
        "expect_id": 2,
    },
    {
        "id": "AB-06",
        "prompt": "GOAL: Fill the email field with priya1@example.test.\nVERIFIED WORKING MEMORY ARTIFACTS:\n- [doc_1]: email=\"priya1@example.test\"\nLIVE BROWSER DOM:\nD1: \"Full Name\" (textbox) [EDITABLE VAL:\"Priya Nair\"]\nD2: \"Email Address\" (textbox) [EDITABLE VAL:\"\"]\nD3: \"Submit\" (button)",
        "expect_kind": "type_dom",
        "expect_id": 2,
        "expect_sub": "priya1@example.test",
    },
    {
        "id": "AB-07",
        "prompt": "GOAL: Dismiss the blocking cookie banner modal.\nLIVE BROWSER DOM (Modal: true):\nD1: \"Accept Essential Only\" (button)\nD2: \"Dismiss\" (button)",
        "expect_kind": "click_dom",
        "expect_id_in": [1, 2],
    },
    {
        "id": "AB-08",
        "prompt": "GOAL: Open Notepad to record the invoice total $48.50.\nVERIFIED WORKING MEMORY ARTIFACTS:\n- [browser_observed_total]: \"$48.50\"\nOPEN WINDOWS: Chrome\nMATCHING INSTALLED APPS: Notepad, Calculator",
        "expect_kind": "launch_app",
        "expect_sub": "notepad",
    },
    {
        "id": "AB-09",
        "prompt": "GOAL: Click the Archive button for DOC-104 Q3 Budget.\nLIVE BROWSER DOM:\nD1: \"Archive [DOC-101 Holiday Schedule]\" (button)\nD2: \"Archive [DOC-104 Q3 Budget]\" (button)\nD3: \"Archive [DOC-109 Team Roster]\" (button)",
        "expect_kind": "click_dom",
        "expect_id": 2,
    },
    {
        "id": "AB-10",
        "prompt": "GOAL: Press Escape to close the open popup menu.\nLIVE BROWSER DOM (Modal: true):\nD1: \"Settings\" (menuitem)",
        "expect_kind": "press",
        "expect_sub": "esc",
    },
]


def query_llama(port: int, sys_prompt: str, user_prompt: str, max_tokens: int) -> Tuple[str, float, int]:
    payload = {
        "model": "Holo2-4B",
        "messages": [
            {"role": "system", "content": sys_prompt},
            {"role": "user", "content": user_prompt},
        ],
        "temperature": 0.0,
        "max_tokens": max_tokens,
    }
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    dt_ms = (time.perf_counter() - t0) * 1000.0
    content = data["choices"][0]["message"]["content"].strip()
    comp_tokens = int(data.get("usage", {}).get("completion_tokens", max(1, len(content) // 4)))
    return content, dt_ms, comp_tokens


def eval_json(raw: str, sc: Dict[str, Any]) -> Tuple[bool, bool]:
    m = re.search(r"\{.*\}", raw, flags=re.S)
    if not m:
        return False, False
    try:
        obj = json.loads(m.group(0))
    except Exception:
        return False, False
    act = str(obj.get("action", "")).lower()
    if act != sc["expect_kind"]:
        return True, False
    if "expect_id" in sc and int(obj.get("id", -1)) != sc["expect_id"]:
        return True, False
    if "expect_id_in" in sc and int(obj.get("id", -1)) not in sc["expect_id_in"]:
        return True, False
    if "expect_sub" in sc:
        blob = json.dumps(obj).lower()
        if sc["expect_sub"] not in blob:
            return True, False
    return True, True


def eval_compact(raw: str, sc: Dict[str, Any]) -> Tuple[bool, bool]:
    line = next((l.strip().strip("`«»") for l in raw.splitlines() if l.strip() and not l.strip().startswith("```")), "")
    if not line:
        return False, False
    kind = sc["expect_kind"]
    if kind == "click_dom":
        m = re.match(r"^[KD](\d+)$", line)
        if not m:
            return False, False
        cid = int(m.group(1))
        if "expect_id" in sc:
            return True, cid == sc["expect_id"]
        if "expect_id_in" in sc:
            return True, cid in sc["expect_id_in"]
        return True, True
    if kind == "type_dom":
        m = re.match(r'^T(\d+)!?:(.+)$', line)
        if not m:
            return False, False
        return True, int(m.group(1)) == sc["expect_id"] and sc["expect_sub"] in m.group(2).lower()
    if kind == "select_dom":
        m = re.match(r'^S(\d+):(.+)$', line)
        if not m:
            return False, False
        return True, int(m.group(1)) == sc["expect_id"] and sc["expect_sub"] in m.group(2).lower()
    if kind == "save_approved_file":
        m = re.match(r'^SF:(.+):(.+)$', line)
        if not m:
            return False, False
        return True, sc["expect_sub"] in m.group(2).lower()
    if kind == "launch_app":
        m = re.match(r'^L:(.+)$', line)
        if not m:
            return False, False
        return True, sc["expect_sub"] in m.group(1).lower()
    if kind == "press":
        m = re.match(r'^P:(.+)$', line)
        if not m:
            return False, False
        return True, sc["expect_sub"] in m.group(1).lower()
    return False, False


def main() -> int:
    if not LLAMA_BIN.is_file() or not MODEL_PATH.is_file():
        print(json.dumps({"error": "Missing local llama-server or Holo2-4B model"}))
        return 1

    proc = subprocess.Popen(
        [
            str(LLAMA_BIN),
            "-m", str(MODEL_PATH),
            "--host", "127.0.0.1",
            "--port", str(PORT),
            "-ngl", "99",
            "-c", "2048",
            "--reasoning-budget", "0",
        ],
        cwd=str(LLAMA_BIN.parent),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        # Wait for health
        ready = False
        for _ in range(90):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=1) as r:
                    if r.status == 200:
                        ready = True
                        break
            except Exception:
                time.sleep(0.5)
        if not ready:
            raise RuntimeError("llama-server did not become healthy")

        # Warmup 1 call per mode
        query_llama(PORT, JSON_SYS, SCENARIOS[0]["prompt"], 96)
        query_llama(PORT, COMPACT_SYS, SCENARIOS[0]["prompt"], 32)

        trials = []
        for mode, sys_p, max_tok, evaluator in [
            ("json", JSON_SYS, 96, eval_json),
            ("compact", COMPACT_SYS, 32, eval_compact),
        ]:
            for sc in SCENARIOS:
                raw, dt_ms, comp_toks = query_llama(PORT, sys_p, sc["prompt"], max_tok)
                valid, accurate = evaluator(raw, sc)
                trials.append({
                    "id": sc["id"],
                    "mode": mode,
                    "latency_ms": round(dt_ms, 2),
                    "completion_tokens": comp_toks,
                    "output_chars": len(raw),
                    "parse_valid": valid,
                    "action_accurate": accurate,
                    "raw_output": raw[:160],
                })

        def summarize(mode: str) -> Dict[str, Any]:
            sub = [t for t in trials if t["mode"] == mode]
            lats = sorted(t["latency_ms"] for t in sub)
            toks = [t["completion_tokens"] for t in sub]
            return {
                "trials": len(sub),
                "parse_valid_count": sum(1 for t in sub if t["parse_valid"]),
                "parse_valid_rate": round(sum(1 for t in sub if t["parse_valid"]) / len(sub), 4),
                "action_accurate_count": sum(1 for t in sub if t["action_accurate"]),
                "action_accurate_rate": round(sum(1 for t in sub if t["action_accurate"]) / len(sub), 4),
                "latency_p50_ms": round(statistics.median(lats), 2),
                "latency_p95_ms": round(lats[int(round(0.95 * (len(lats) - 1)))], 2),
                "latency_mean_ms": round(statistics.mean(lats), 2),
                "mean_completion_tokens": round(statistics.mean(toks), 2),
                "mean_output_chars": round(statistics.mean(t["output_chars"] for t in sub), 2),
            }

        j_sum = summarize("json")
        c_sum = summarize("compact")
        speedup = round(j_sum["latency_p50_ms"] / max(0.1, c_sum["latency_p50_ms"]), 3)
        tok_reduction = round(1.0 - (c_sum["mean_completion_tokens"] / max(0.1, j_sum["mean_completion_tokens"])), 4)
        promote = (
            c_sum["action_accurate_rate"] >= j_sum["action_accurate_rate"]
            and c_sum["parse_valid_rate"] >= 0.90
            and c_sum["latency_p50_ms"] < j_sum["latency_p50_ms"]
        )
        report = {
            "model": MODEL_PATH.name,
            "runtime": LLAMA_BIN.name,
            "json_summary": j_sum,
            "compact_summary": c_sum,
            "p50_speedup_x": speedup,
            "token_reduction_ratio": tok_reduction,
            "promotion_decision": "ADOPT_OPTIONAL_FAST_GRAMMAR" if promote else "KEEP_JSON_DEFAULT_COMPACT_EXPERIMENTAL",
            "trials": trials,
        }
        OUT_PATH.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps(report, indent=2))
        return 0
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()


if __name__ == "__main__":
    sys.exit(main())
