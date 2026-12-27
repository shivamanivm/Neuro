#!/usr/bin/env python3
import json
import sys
from pathlib import Path

tag = sys.argv[1] if len(sys.argv) > 1 else "sweep46_v1"
root = Path(__file__).resolve().parent / "runs" / tag
ev = json.loads((root / "evidence.json").read_text(encoding="utf-8"))
for t in ev["trials"]:
    if t["status"] != "FAIL":
        continue
    cid = t["id"]
    tr_num = t["trial"]
    a = json.loads((root / cid / f"trial{tr_num}" / "agent.log").read_text(encoding="utf-8")).get("agent_response", {})
    o = json.loads((root / cid / f"trial{tr_num}" / "observer.log").read_text(encoding="utf-8"))
    tr = json.loads((root / cid / f"trial{tr_num}" / "trace.json").read_text(encoding="utf-8"))
    steps = [
        (s.get("turn"), s.get("action_kind"), s.get("dispatcher_outcome"), (s.get("target_app") or "")[:24])
        for s in tr.get("steps", [])[:8]
    ]
    print(f"=== {cid} t{tr_num} dur={t['duration_ms']}ms term={t['actual_terminal']} claimed={t['agent_claimed_success']} viol={t['constraint_violation']} ===")
    print("  REPLY:", (a.get("reply") or "")[:200])
    print("  NOTES:", o.get("notes"))
    print("  REQ:", [(r.get("description","")[:45], r.get("verified")) for r in tr.get("required_outcomes", [])])
    print("  STEPS:", steps)
