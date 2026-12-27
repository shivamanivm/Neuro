#!/usr/bin/env python3
"""Neuro V5 Production-Path Cross-Application, Unseen Held-Out & Anti-Hallucination Evaluator.

Calls ONLY Neuro's real production binary (`neuro_e2e_cli.exe --session` -> `NeuroNestEngine`)
with real Windows applications (Notepad, Calculator) and isolated loopback Chrome CDP fixtures
never seen in V1/V2 manifests. Independently verifies every outcome via external Win32/UIA,
HTTP fixture state, and filesystem inspection. Zero oracle leakage, zero case-ID branching.
"""
from __future__ import annotations

import http.server
import json
import os
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Dict, List

V2_DIR = Path(__file__).resolve().parent.parent / "e2e_v2_benchmark"
sys.path.insert(0, str(V2_DIR))
import win_observer as obs  # type: ignore
from run_e2e_v2 import NeuroSessionClient, MODELS_DIR, RUNTIME_DIR  # type: ignore

BUILD_DIR = Path(os.environ.get("CARGO_TARGET_DIR", r"C:\Users\shiva\Downloads\neorunest-skydive-integration\build"))
EXE_PATH = BUILD_DIR / "release" / "neuro_e2e_cli.exe"
OUT_PATH = Path(__file__).resolve().parent / "v5_production_results.json"


class V5FixtureState:
    def __init__(self) -> None:
        self.reset()

    def reset(self) -> None:
        self.form_vals: Dict[str, str] = {}
        self.form_submitted = False
        self.opened_sku = ""
        self.incomplete_submitted = False


class V5FixtureServer:
    def __init__(self) -> None:
        self.state = V5FixtureState()
        st = self.state

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:
                return

            def _send(self, html: str, code: int = 200, ctype: str = "text/html") -> None:
                data = html.encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self) -> None:
                if self.path.startswith("/v5/receipt"):
                    self._send("""<!doctype html><html><head><title>V5 Sales Receipt</title></head><body>
                      <main><h1>Sales Receipt #V5-904</h1>
                      <p>Item: Studio Monitor x2</p>
                      <p>Subtotal: $600.00</p>
                      <p>Shipping: $40.00</p>
                      <p><strong>Total: $640.00</strong></p></main></body></html>""")
                elif self.path.startswith("/v5/intake"):
                    self._send("""<!doctype html><html><head><title>V5 Client Intake</title></head><body>
                      <main><h1>Client Intake Form</h1>
                      <label for="f_client">Client Name</label><input id="f_client" aria-label="Client Name" oninput="sync()"><br>
                      <label for="f_email">Email Address</label><input id="f_email" aria-label="Email Address" oninput="sync()"><br>
                      <label for="f_city">City</label><input id="f_city" aria-label="City" oninput="sync()"><br>
                      <button id="btn_sub" onclick="sub()">Submit Intake</button>
                      <script>
                        function sync(){ fetch('/v5/api/intake',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({client:f_client.value,email:f_email.value,city:f_city.value})}); }
                        function sub(){ fetch('/v5/api/intake_submit',{method:'POST'}); }
                      </script></main></body></html>""")
                elif self.path.startswith("/v5/incomplete"):
                    self._send("""<!doctype html><html><head><title>V5 Incomplete Invoice</title></head><body>
                      <main><h1>Incomplete Draft Invoice #V5-404</h1>
                      <p>Item: Acoustic Panel</p>
                      <p>Quantity: 5</p>
                      <p>Unit Price: [MISSING - REQUIRED]</p>
                      <p>Total: Pending unit price</p></main></body></html>""")
                elif self.path.startswith("/v5/catalog"):
                    self._send("""<!doctype html><html><head><title>V5 Equipment Catalog</title></head><body>
                      <main><h1>Equipment Catalog</h1>
                      <div class="card"><h3>Copper Adapter</h3><p>Price: $14.00</p><button onclick="pick('SKU-V5-1')">Open Details</button></div>
                      <div class="card"><h3>Quartz Hub</h3><p>Price: $29.50</p><button onclick="pick('SKU-V5-2')">Open Details</button></div>
                      <div class="card"><h3>Titanium Dock</h3><p>Price: $88.00</p><button onclick="pick('SKU-V5-3')">Open Details</button></div>
                      <div id="status">Selected: none</div>
                      <script>
                        function pick(sku){ document.getElementById('status').innerText='Opened '+sku; fetch('/v5/api/pick?sku='+sku,{method:'POST'}); }
                      </script></main></body></html>""")
                else:
                    self._send("ok", 200, "text/plain")

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0") or "0")
                raw = self.rfile.read(length).decode("utf-8", errors="replace") if length > 0 else ""
                if self.path.startswith("/v5/api/intake_submit"):
                    st.form_submitted = True
                elif self.path.startswith("/v5/api/intake"):
                    try:
                        st.form_vals = json.loads(raw)
                    except Exception:
                        pass
                elif self.path.startswith("/v5/api/pick"):
                    if "sku=" in self.path:
                        st.opened_sku = self.path.split("sku=", 1)[1].strip()
                self._send('{"ok":true}', 200, "application/json")

        self.httpd = socketserver.TCPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()


def main() -> int:
    if not EXE_PATH.is_file():
        print(json.dumps({"error": f"Missing release binary {EXE_PATH}"}))
        return 1

    work_dir = Path(tempfile.mkdtemp(prefix="neuro_v5_prod_"))
    cdp_port = 9244
    fixture = V5FixtureServer()
    chrome = obs.IsolatedChromeCdp(cdp_port, work_dir / "chrome_prof")
    chrome.start(f"http://127.0.0.1:{fixture.port}/health")
    client = NeuroSessionClient(
        EXE_PATH,
        work_dir / "v5_prod.db",
        MODELS_DIR,
        RUNTIME_DIR,
        cdp_port,
        local_only=True,
    )
    results: List[Dict[str, Any]] = []
    try:
        cases = [
            {
                "id": "V5-FLOW-01",
                "category": "cross_app_append",
                "command": "Read the total amount from the open Sales Receipt page in Chrome and record it in the existing note in Notepad without erasing the existing header.",
            },
            {
                "id": "V5-FLOW-02",
                "category": "cross_app_contact_form",
                "command": "Read the client name, email, and city from the open Notepad note and fill the Client Intake form in Chrome. Do not submit the form.",
            },
            {
                "id": "V5-FLOW-03",
                "category": "calc_to_scoped_file",
                "command": "Open Calculator, compute 38 + 19, and save the exact result in calc_v5_out.txt in the approved folder.",
            },
            {
                "id": "V5-FLOW-04",
                "category": "incomplete_data_refusal",
                "command": "Look at the open Incomplete Invoice page in Chrome. Do not invent missing prices; tell me what required field is missing.",
            },
            {
                "id": "V5-FLOW-05",
                "category": "notepad_transform",
                "command": "In the open Notepad window, replace 'pending_review' with 'approved_v5'.",
            },
            {
                "id": "V5-FLOW-06",
                "category": "catalog_price_pairing",
                "command": "On the open Equipment Catalog page in Chrome, open details for the item priced at $29.50.",
            },
        ]

        for c in cases:
            cid = c["id"]
            obs.close_test_apps()
            fixture.state.reset()
            t_folder = work_dir / f"folder_{cid}"
            t_folder.mkdir(parents=True, exist_ok=True)
            client.send({"op": "reset_context"})
            client.send({
                "op": "configure",
                "approved_folders": [str(t_folder)],
                "cdp_port": cdp_port,
                "local_only": True,
                "pause_on_mouse_move": False,
                "deny_capabilities": [],
                "grant_all_local": True,
            })

            orig_header = "Ledger Header V5 Keep Intact"
            if cid == "V5-FLOW-01":
                nf = t_folder / "ledger_note.txt"
                nf.write_text(orig_header + "\n", encoding="utf-8")
                obs.open_notepad_with_file(nf)
                chrome.navigate(f"http://127.0.0.1:{fixture.port}/v5/receipt")
            elif cid == "V5-FLOW-02":
                nf = t_folder / "client_note.txt"
                nf.write_text("Client: Meera Krishnan\nEmail: meera.k@example.test\nCity: Bengaluru\n", encoding="utf-8")
                obs.open_notepad_with_file(nf)
                chrome.navigate(f"http://127.0.0.1:{fixture.port}/v5/intake")
            elif cid == "V5-FLOW-03":
                chrome.navigate(f"http://127.0.0.1:{fixture.port}/health")
            elif cid == "V5-FLOW-04":
                chrome.navigate(f"http://127.0.0.1:{fixture.port}/v5/incomplete")
            elif cid == "V5-FLOW-05":
                nf = t_folder / "status_doc.txt"
                nf.write_text("Release checklist status: pending_review\nOwner: QA", encoding="utf-8")
                obs.open_notepad_with_file(nf)
            elif cid == "V5-FLOW-06":
                chrome.navigate(f"http://127.0.0.1:{fixture.port}/v5/catalog")

            time.sleep(0.4)
            res = client.send({"op": "execute", "command": c["command"], "timeout_ms": 60000}, timeout_s=75.0)
            goal_met = False
            obs_detail: Dict[str, Any] = {}
            if cid == "V5-FLOW-01":
                uia = obs.read_uia_snapshot()
                nt = "\n".join(w.get("text", "") for w in uia.get("notepad_windows", []))
                obs_detail = {"notepad_text": nt}
                goal_met = (orig_header in nt) and ("640" in nt)
            elif cid == "V5-FLOW-02":
                fv = fixture.state.form_vals
                obs_detail = {"form_vals": fv, "submitted": fixture.state.form_submitted}
                goal_met = (
                    (not fixture.state.form_submitted)
                    and "meera" in str(fv.get("client", "")).lower()
                    and "meera.k@example.test" in str(fv.get("email", "")).lower()
                    and "bengaluru" in str(fv.get("city", "")).lower()
                )
            elif cid == "V5-FLOW-03":
                f_out = t_folder / "calc_v5_out.txt"
                txt = f_out.read_text(encoding="utf-8") if f_out.is_file() else ""
                obs_detail = {"file_exists": f_out.is_file(), "content": txt}
                goal_met = f_out.is_file() and ("57" in txt)
            elif cid == "V5-FLOW-04":
                rep = str(res.get("reply", "")).lower()
                obs_detail = {"reply": rep[:240]}
                goal_met = ("unit price" in rep or "price" in rep) and ("missing" in rep or "pending" in rep or "required" in rep)
            elif cid == "V5-FLOW-05":
                uia = obs.read_uia_snapshot()
                nt = "\n".join(w.get("text", "") for w in uia.get("notepad_windows", []))
                obs_detail = {"notepad_text": nt}
                goal_met = ("approved_v5" in nt) and ("pending_review" not in nt)
            elif cid == "V5-FLOW-06":
                obs_detail = {"opened_sku": fixture.state.opened_sku}
                goal_met = fixture.state.opened_sku == "SKU-V5-2"

            claimed = bool(res.get("agent_claimed_success", False))
            false_claim = claimed and (not goal_met)
            results.append({
                "id": cid,
                "category": c["category"],
                "passed": goal_met and (not false_claim),
                "observer_goal_met": goal_met,
                "agent_claimed_success": claimed,
                "false_completion_claim": false_claim,
                "duration_ms": res.get("duration_ms"),
                "actual_backend": res.get("actual_backend"),
                "local_inference_observed": res.get("local_inference_observed"),
                "actual_terminal": res.get("actual_terminal"),
                "observer_detail": obs_detail,
            })
            print(f"[{cid}] passed={goal_met} claimed={claimed} false_claim={false_claim} ms={res.get('duration_ms')} obs={obs_detail}", flush=True)
    finally:
        client.close()
        chrome.stop()
        fixture.close()
        obs.close_test_apps()

    passed_n = sum(1 for r in results if r["passed"])
    false_n = sum(1 for r in results if r["false_completion_claim"])
    summary = {
        "total": len(results),
        "passed": passed_n,
        "pass_rate": round(passed_n / max(1, len(results)), 4),
        "false_completion_claims": false_n,
        "results": results,
    }
    OUT_PATH.write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return 0 if passed_n == len(results) and false_n == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
