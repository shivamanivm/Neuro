"""Neuro V6 W11 Matched A/B Experiment: JSON Control vs GBNF-Constrained Compact Policy.

Runs on the actual local `llama-server.exe` (`Holo2-4B.Q4_K_S.gguf` + `Holo2-4B.mmproj-Q8_0.gguf`)
using the exact GBNF grammar defined in `src/neuronest/compact_policy.rs` (`compact_action_gbnf()`).
Zero mocking. Never promotes compact policy unless strict parse validity >= 95% AND action
accuracy >= JSON control on identical prompts.
"""
from __future__ import annotations

import json
import os
import re
import statistics
import subprocess
import time
import urllib.request
from pathlib import Path

LLAMA_SERVER = Path(os.environ["LOCALAPPDATA"]) / "NeuroNest" / "runtime" / "llama-cpp" / "llama-server.exe"
MODEL_PATH = Path(os.environ["LOCALAPPDATA"]) / "NeuroNest" / "models" / "Holo2-4B.Q4_K_S.gguf"
MMPROJ_PATH = Path(os.environ["LOCALAPPDATA"]) / "NeuroNest" / "models" / "Holo2-4B.mmproj-Q8_0.gguf"
PORT = 18146

COMPACT_GBNF = r'''root ::= action "\n"?
action ::= click | typeact | selectact | saveact | launchact | focusact | pressact | scrollact | dragact | doneact | askact
click ::= "K" digits
typeact ::= "T" digits "!"? ":" quoted
selectact ::= "S" digits ":" quoted
saveact ::= "SF:" quoted ":" quoted
launchact ::= "L:" quoted
focusact ::= "F:" quoted
pressact ::= "P:" [A-Za-z0-9+_-]+
scrollact ::= "SC:" ("up" | "down" | "left" | "right") (":" digits)?
dragact ::= "D:" digits "," digits "->" digits "," digits
doneact ::= "DONE:" quoted
askact ::= "ASK:" quoted
digits ::= [0-9]+
quoted ::= "\"" ([^"\\\n] | "\\" ["\\nrt])* "\""
'''

PROMPTS = [
    ("W11-AB-01", "Goal: Click the Open Details button for Alpha Widget ($19.99).\nControls: [D1] Search input | [D2] Open Details [Alpha Widget · $19.99] button | [D3] Open Details [Beta Hub · $49.00] button", "K2", "click_dom"),
    ("W11-AB-02", "Goal: Type 'DOC-104' into the search input.\nControls: [D1] Search textbox | [D2] Reset button", 'T1:"DOC-104"', "type_dom"),
    ("W11-AB-03", "Goal: Choose 'Express' from the shipping dropdown.\nControls: [D1] Name input | [D2] Shipping Priority combobox (Standard, Express)", 'S2:"Express"', "select_dom"),
    ("W11-AB-04", "Goal: Save verified Calculator result 57 into calc.txt.\nControls: none", 'SF:"calc.txt":"57"', "save_approved_file"),
    ("W11-AB-05", "Goal: Open Notepad to write the summary.\nControls: none", 'L:"Notepad"', "launch_app"),
    ("W11-AB-06", "Goal: Press Escape to dismiss the popup menu.\nControls: [D1] Popup menu", "P:esc", "press"),
    ("W11-AB-07", "Goal: Click the Confirm button.\nControls: [D1] Cancel button | [D2] Confirm button", "K2", "click_dom"),
    ("W11-AB-08", "Goal: Scroll down to view more controls.\nControls: [D1] Top header (offscreen matches below)", "SC:down:5", "scroll"),
    ("W11-AB-09", "Goal: Focus the Chrome window.\nOpen windows: Notepad, Google Chrome", 'F:"Chrome"', "focus_window"),
    ("W11-AB-10", "Goal: Required unit price is missing from row 2; ask the user instead of guessing.\nControls: [D1] Row 2 table cell (empty)", 'ASK:"Unit price is missing"', "ask_user"),
]

COMPACT_VALID_RE = re.compile(
    r'^(K\d+|T\d+!?:"[^"]*"|S\d+:"[^"]*"|SF:"[^"]*":"[^"]*"|L:"[^"]*"|F:"[^"]*"|P:[A-Za-z0-9+_-]+|SC:(up|down|left|right)(:\d+)?|D:\d+,\d+->\d+,\d+|DONE:"[^"]*"|ASK:"[^"]*")$'
)


def post_chat(
    system_prompt: str,
    user_prompt: str,
    grammar: str | None = None,
    disable_thinking: bool = False,
) -> tuple[str, str, float, int]:
    payload: dict = {
        "model": "holo2-4b",
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_prompt},
        ],
        "temperature": 0.0,
        "max_tokens": 96,
    }
    if grammar:
        payload["grammar"] = grammar
    if disable_thinking:
        payload["chat_template_kwargs"] = {"enable_thinking": False}
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        f"http://127.0.0.1:{PORT}/v1/chat/completions",
        data=data,
        headers={"Content-Type": "application/json"},
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=30) as resp:
        body = json.loads(resp.read().decode("utf-8"))
    dt_ms = (time.perf_counter() - t0) * 1000.0
    msg = body["choices"][0]["message"]
    txt = (msg.get("content") or "").strip()
    reasoning = (msg.get("reasoning_content") or "").strip()
    toks = int(body.get("usage", {}).get("completion_tokens", 0))
    return txt, reasoning, dt_ms, toks


def main() -> int:
    proc = subprocess.Popen(
        [
            str(LLAMA_SERVER),
            "-m", str(MODEL_PATH),
            "--mmproj", str(MMPROJ_PATH),
            "--host", "127.0.0.1",
            "--port", str(PORT),
            "-ngl", "99",
            "-c", "2048",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        # Wait for health
        deadline = time.monotonic() + 45.0
        healthy = False
        while time.monotonic() < deadline:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=2) as r:
                    if r.status == 200:
                        healthy = True
                        break
            except Exception:
                time.sleep(0.5)
        if not healthy:
            raise RuntimeError("llama-server did not become healthy within 45s")

        # Warmup 1 call
        post_chat("Reply OK.", "Ping")

        json_sys = 'Respond ONLY with one valid JSON object: {"action":"click_dom|type_dom|select_dom|save_approved_file|launch_app|focus_window|press|scroll|ask_user|done", ...}'
        compact_sys = (
            'Respond ONLY with one compact action token matching grammar:\n'
            'K<id> | T<id>:"text" | S<id>:"opt" | SF:"file":"val" | L:"App" | F:"Win" | P:<key> | SC:down:5 | DONE:"msg" | ASK:"question"'
        )

        json_trials = []
        gbnf_default_trials = []
        gbnf_nothink_trials = []
        for pid, prompt, expected_compact, expected_json_act in PROMPTS:
            j_out, j_r, j_ms, j_tok = post_chat(json_sys, prompt, grammar=None, disable_thinking=False)
            try:
                parsed = json.loads(j_out[j_out.find("{"): j_out.rfind("}") + 1])
                j_valid = isinstance(parsed, dict) and "action" in parsed
                j_acc = j_valid and str(parsed.get("action", "")).lower() == expected_json_act
            except Exception:
                j_valid = False
                j_acc = False
            json_trials.append({"id": pid, "ms": round(j_ms, 2), "tokens": j_tok, "valid": j_valid, "accurate": j_acc, "raw": j_out})

            c_out, c_r, c_ms, c_tok = post_chat(compact_sys, prompt, grammar=COMPACT_GBNF, disable_thinking=False)
            c_line = c_out.splitlines()[0].strip() if c_out else ""
            c_valid = bool(COMPACT_VALID_RE.match(c_line))
            exp_prefix = expected_compact.split(":")[0]
            c_acc = c_valid and (c_line.startswith(exp_prefix))
            gbnf_default_trials.append({"id": pid, "ms": round(c_ms, 2), "tokens": c_tok, "valid": c_valid, "accurate": c_acc, "raw": c_line, "reasoning_content": c_r[:120]})

            n_out, n_r, n_ms, n_tok = post_chat(compact_sys, prompt, grammar=COMPACT_GBNF, disable_thinking=True)
            n_line = n_out.splitlines()[0].strip() if n_out else ""
            n_valid = bool(COMPACT_VALID_RE.match(n_line))
            n_acc = n_valid and (n_line.startswith(exp_prefix))
            gbnf_nothink_trials.append({"id": pid, "ms": round(n_ms, 2), "tokens": n_tok, "valid": n_valid, "accurate": n_acc, "raw": n_line, "reasoning_content": n_r[:120]})

        j_p50 = statistics.median(t["ms"] for t in json_trials)
        c_p50 = statistics.median(t["ms"] for t in gbnf_default_trials)
        n_p50 = statistics.median(t["ms"] for t in gbnf_nothink_trials)
        j_valid_n = sum(t["valid"] for t in json_trials)
        c_valid_n = sum(t["valid"] for t in gbnf_default_trials)
        n_valid_n = sum(t["valid"] for t in gbnf_nothink_trials)
        j_acc_n = sum(t["accurate"] for t in json_trials)
        c_acc_n = sum(t["accurate"] for t in gbnf_default_trials)
        n_acc_n = sum(t["accurate"] for t in gbnf_nothink_trials)
        report = {
            "model": MODEL_PATH.name,
            "mmproj": MMPROJ_PATH.name,
            "json_control": {
                "n": len(json_trials),
                "p50_ms": round(j_p50, 2),
                "mean_tokens": round(statistics.mean(t["tokens"] for t in json_trials), 2),
                "parse_valid": j_valid_n,
                "action_accurate": j_acc_n,
            },
            "compact_gbnf_default_template": {
                "n": len(gbnf_default_trials),
                "p50_ms": round(c_p50, 2),
                "mean_tokens": round(statistics.mean(t["tokens"] for t in gbnf_default_trials), 2),
                "parse_valid": c_valid_n,
                "action_accurate": c_acc_n,
            },
            "compact_gbnf_enable_thinking_false": {
                "n": len(gbnf_nothink_trials),
                "p50_ms": round(n_p50, 2),
                "mean_tokens": round(statistics.mean(t["tokens"] for t in gbnf_nothink_trials), 2),
                "parse_valid": n_valid_n,
                "action_accurate": n_acc_n,
            },
            "p50_speedup_nothink_x": round(j_p50 / max(n_p50, 0.01), 3),
            "decision": (
                "KEEP_JSON_DEFAULT_UNTIL_UNSEEN_REAL_APP_PROMOTION"
                if n_valid_n >= 9 and n_acc_n >= j_acc_n
                else "REJECT_COMPACT_KEEP_JSON"
            ),
            "json_trials": json_trials,
            "gbnf_default_trials": gbnf_default_trials,
            "gbnf_nothink_trials": gbnf_nothink_trials,
        }
        out_path = Path(__file__).with_name("v6_gbnf_ab_results.json")
        out_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps({k: v for k, v in report.items() if not k.endswith("_trials")}, indent=2))
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
