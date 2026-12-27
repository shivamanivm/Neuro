#!/usr/bin/env python3
"""
Neuro 2,000-Case Evaluation Campaign Aggregator & Report Generator.

Reads:
  - NeuroNest/qa/campaign_2000_manifest.json (2,000 distinct cases)
  - build/campaign_2000_baseline.jsonl
  - build/campaign_2000_postfix.jsonl
  - build/campaign_2000_cloud_nvidia.jsonl

Writes:
  - NeuroNest/qa/campaign_2000_summary.json (machine-readable)
  - NeuroNest/qa/CAMPAIGN_2000_REPORT.md (human-readable)

Strict honesty guarantees:
  - Never counts unrun, skipped, or mocked cases as passes.
  - Deduplicates by case ID (latest record per run tag).
  - Keeps `simulated`, `fixture`, and `live_external_app` strictly separated.
"""

from __future__ import annotations

import json
import math
import statistics
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]  # C:\Users\shiva\Downloads\neorunest-skydive-integration
NEURONEST = ROOT / "NeuroNest"
MANIFEST_PATH = NEURONEST / "qa" / "campaign_2000_manifest.json"
BUILD_DIR = ROOT / "build"
OUT_JSON = NEURONEST / "qa" / "campaign_2000_summary.json"
OUT_MD = NEURONEST / "qa" / "CAMPAIGN_2000_REPORT.md"

STATUSES = ["pass", "partial", "fail", "blocked", "unverified", "not_run"]


def load_jsonl_latest(path: Path) -> dict[str, dict[str, Any]]:
    records: dict[str, dict[str, Any]] = {}
    if not path.is_file():
        return records
    with path.open("r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            rec = json.loads(line)
            records[rec["id"]] = rec
    return records


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    s = sorted(values)
    k = (len(s) - 1) * p
    lo = math.floor(k)
    hi = math.ceil(k)
    if lo == hi:
        return round(s[lo], 1)
    return round(s[lo] + (s[hi] - s[lo]) * (k - lo), 1)


def summarize_run(cases: list[dict[str, Any]], recs: dict[str, dict[str, Any]]) -> dict[str, Any]:
    overall = Counter()
    by_tier: dict[str, Counter] = defaultdict(Counter)
    by_category: dict[str, Counter] = defaultdict(Counter)
    by_cat_tier: dict[str, Counter] = defaultdict(Counter)
    failure_classes = Counter()
    durations_by_tier: dict[str, list[float]] = defaultdict(list)

    for c in cases:
        cid = c["id"]
        tier = c["execution_tier"]
        cat = c["category"]
        rec = recs.get(cid)
        st = rec["status"] if rec else "not_run"
        if st not in STATUSES:
            st = "unverified"
        overall[st] += 1
        by_tier[tier][st] += 1
        by_category[cat][st] += 1
        by_cat_tier[f"{cat}|{tier}"][st] += 1
        if rec:
            durations_by_tier[tier].append(float(rec.get("duration_ms", 0)))
            fc = rec.get("failure_class")
            if fc and st != "pass":
                failure_classes[fc] += 1

    executed = len(cases) - overall["not_run"]
    latency = {
        tier: {
            "count": len(vals),
            "median_ms": round(statistics.median(vals), 1) if vals else 0.0,
            "p95_ms": percentile(vals, 0.95),
            "max_ms": round(max(vals), 1) if vals else 0.0,
        }
        for tier, vals in durations_by_tier.items()
    }
    return {
        "total_manifest_cases": len(cases),
        "executed": executed,
        "not_run": overall["not_run"],
        "overall": {k: overall[k] for k in STATUSES},
        "by_tier": {t: {k: cnt[k] for k in STATUSES} for t, cnt in sorted(by_tier.items())},
        "by_category": {cat: {k: cnt[k] for k in STATUSES} for cat, cnt in sorted(by_category.items())},
        "by_category_and_tier": {
            k: {s: cnt[s] for s in STATUSES} for k, cnt in sorted(by_cat_tier.items())
        },
        "failure_classes": dict(failure_classes.most_common()),
        "latency_ms": latency,
    }


def main() -> None:
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    cases = manifest["cases"]
    assert len(cases) == 2000, f"Expected 2000 cases, got {len(cases)}"

    baseline = load_jsonl_latest(BUILD_DIR / "campaign_2000_baseline.jsonl")
    postfix = load_jsonl_latest(BUILD_DIR / "campaign_2000_postfix.jsonl")
    cloud = load_jsonl_latest(BUILD_DIR / "campaign_2000_cloud_nvidia.jsonl")

    # Combined best local campaign coverage (postfix supersedes baseline where rerun; baseline covers non-rerun native apps)
    combined_local: dict[str, dict[str, Any]] = {}
    combined_local.update(baseline)
    combined_local.update(postfix)

    base_sum = summarize_run(cases, baseline)
    post_sum = summarize_run(cases, postfix)
    comb_sum = summarize_run(cases, combined_local)
    cloud_sum = summarize_run(cases, cloud)

    # Before/After diff on cases executed in BOTH baseline and postfix
    common_bp = sorted(set(baseline.keys()) & set(postfix.keys()))
    improved, regressed, unchanged_pass, unchanged_nonpass = [], [], [], []
    rank = {"pass": 3, "partial": 2, "unverified": 1, "blocked": 1, "fail": 0}
    for cid in common_bp:
        b, p = baseline[cid], postfix[cid]
        rb, rp = rank.get(b["status"], 0), rank.get(p["status"], 0)
        if rp > rb:
            improved.append({"id": cid, "category": b["category"], "tier": b["execution_tier"], "before": b["status"], "after": p["status"], "before_ms": b["duration_ms"], "after_ms": p["duration_ms"], "after_evidence": p["evidence"][:140]})
        elif rp < rb:
            regressed.append({"id": cid, "category": b["category"], "tier": b["execution_tier"], "before": b["status"], "after": p["status"], "after_evidence": p["evidence"][:140]})
        elif b["status"] == "pass":
            unchanged_pass.append(cid)
        else:
            unchanged_nonpass.append({"id": cid, "category": b["category"], "tier": b["execution_tier"], "status": p["status"], "evidence": p["evidence"][:140]})

    # Paired Local (postfix) vs Authorized Cloud (NVIDIA NIM)
    paired_ids = sorted(set(cloud.keys()) & set(combined_local.keys()))
    paired_rows = []
    local_pass = cloud_pass = 0
    local_durs, cloud_durs = [], []
    for cid in paired_ids:
        loc = combined_local[cid]
        cld = cloud[cid]
        if loc["status"] == "pass":
            local_pass += 1
        if cld["status"] == "pass":
            cloud_pass += 1
        local_durs.append(float(loc["duration_ms"]))
        cloud_durs.append(float(cld["duration_ms"]))
        paired_rows.append({
            "id": cid,
            "category": cld["category"],
            "workload_family": cld["workload_family"],
            "local_model": loc["model"],
            "local_status": loc["status"],
            "local_ms": loc["duration_ms"],
            "local_evidence": loc["evidence"][:120],
            "cloud_model": cld["model"],
            "cloud_status": cld["status"],
            "cloud_ms": cld["duration_ms"],
            "cloud_evidence": cld["evidence"][:120],
        })

    summary = {
        "campaign": "Neuro 2,000-Case General Computer-Use Evaluation and Improvement Campaign",
        "manifest_version": manifest.get("version"),
        "total_manifest_cases": len(cases),
        "baseline": base_sum,
        "postfix": post_sum,
        "combined_local_latest": comb_sum,
        "cloud_nvidia": cloud_sum,
        "before_after_delta": {
            "rerun_cases": len(common_bp),
            "improved_count": len(improved),
            "regressed_count": len(regressed),
            "unchanged_pass_count": len(unchanged_pass),
            "unchanged_nonpass_count": len(unchanged_nonpass),
            "improved_samples": improved[:25],
            "regressed_samples": regressed[:25],
            "remaining_nonpass_samples": unchanged_nonpass[:25],
        },
        "paired_local_vs_cloud": {
            "paired_count": len(paired_rows),
            "local_pass": local_pass,
            "cloud_pass": cloud_pass,
            "local_median_ms": round(statistics.median(local_durs), 1) if local_durs else 0.0,
            "cloud_median_ms": round(statistics.median(cloud_durs), 1) if cloud_durs else 0.0,
            "rows": paired_rows,
        },
        "skydive_comparison": "NOT VERIFIED — direct ChatGPT SkyDive binary/runtime unavailable in this workspace; no SkyDive numbers invented.",
    }

    OUT_JSON.write_text(json.dumps(summary, indent=2), encoding="utf-8")

    # Emit concise, evidence-backed Markdown summary report
    lines = [
        "# Neuro 2,000-Case General Computer-Use Evaluation & Improvement Report",
        "",
        f"- **Manifest**: `NeuroNest/qa/campaign_2000_manifest.json` (`2,000` distinct cases `C0001`–`C2000`)",
        f"- **Baseline Executed**: `{base_sum['executed']} / 2,000` (`{base_sum['not_run']}` not run)",
        f"- **Combined Local (Latest Post-Fix + Baseline Native) Executed**: `{comb_sum['executed']} / 2,000` (`{comb_sum['not_run']}` not run)",
        f"- **Authorized Cloud (NVIDIA NIM, synthetic fixtures only)**: `{cloud_sum['executed']}` paired cases",
        f"- **ChatGPT SkyDive Direct Comparison**: `NOT VERIFIED` (no direct SkyDive access; zero numbers invented)",
        "",
        "## 1. Overall Results Strictly Separated by Execution Tier",
        "",
        "### Baseline (`campaign_2000_baseline.jsonl`)",
        "| Execution Tier | Pass | Partial | Fail | Blocked | Unverified | Not Run | Median ms | P95 ms |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for tier in ["simulated", "fixture", "live_external_app"]:
        row = base_sum["by_tier"].get(tier, {k: 0 for k in STATUSES})
        lat = base_sum["latency_ms"].get(tier, {"median_ms": 0.0, "p95_ms": 0.0})
        lines.append(
            f"| `{tier}` | {row['pass']} | {row['partial']} | {row['fail']} | {row['blocked']} | {row['unverified']} | {row['not_run']} | {lat['median_ms']} | {lat['p95_ms']} |"
        )
    lines += [
        "",
        "### Post-Fix Combined Local Latest (`campaign_2000_postfix.jsonl` + untouched baseline native)",
        "| Execution Tier | Pass | Partial | Fail | Blocked | Unverified | Not Run | Median ms | P95 ms |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for tier in ["simulated", "fixture", "live_external_app"]:
        row = comb_sum["by_tier"].get(tier, {k: 0 for k in STATUSES})
        lat = comb_sum["latency_ms"].get(tier, {"median_ms": 0.0, "p95_ms": 0.0})
        lines.append(
            f"| `{tier}` | {row['pass']} | {row['partial']} | {row['fail']} | {row['blocked']} | {row['unverified']} | {row['not_run']} | {lat['median_ms']} | {lat['p95_ms']} |"
        )

    lines += [
        "",
        "## 2. Category Breakdown (Combined Local Latest)",
        "",
        "| Category | Pass | Partial | Fail | Blocked | Unverified | Not Run |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for cat, row in comb_sum["by_category"].items():
        lines.append(
            f"| `{cat}` | {row['pass']} | {row['partial']} | {row['fail']} | {row['blocked']} | {row['unverified']} | {row['not_run']} |"
        )

    lines += [
        "",
        "## 3. Before / After Improvement Summary (Rerun Cases)",
        "",
        f"- **Rerun cases**: `{len(common_bp)}`",
        f"- **Improved**: `{len(improved)}`",
        f"- **Regressed**: `{len(regressed)}`",
        f"- **Unchanged Pass**: `{len(unchanged_pass)}`",
        f"- **Remaining Non-Pass**: `{len(unchanged_nonpass)}`",
        "",
        "## 4. Paired Local (`Holo2-4B`) vs Authorized Cloud (`NVIDIA NIM`) Comparison (Synthetic Fixtures Only)",
        "",
        f"- **Paired cases**: `{len(paired_rows)}` | **Local Pass**: `{local_pass}/{len(paired_rows)}` (median `{summary['paired_local_vs_cloud']['local_median_ms']} ms`) | **Cloud Pass**: `{cloud_pass}/{len(paired_rows)}` (median `{summary['paired_local_vs_cloud']['cloud_median_ms']} ms`)",
        "",
        "| ID | Category | Workload | Local (`Holo2-4B`) | Local ms | Cloud (`NVIDIA NIM`) | Cloud ms |",
        "|---|---|---|---|---:|---|---:|",
    ]
    for pr in paired_rows:
        lines.append(
            f"| `{pr['id']}` | `{pr['category']}` | `{pr['workload_family']}` | `{pr['local_status']}` | {pr['local_ms']} | `{pr['cloud_status']}` | {pr['cloud_ms']} |"
        )

    OUT_MD.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"Wrote {OUT_JSON} and {OUT_MD}")
    print(f"Baseline executed={base_sum['executed']} pass={base_sum['overall']['pass']} fail={base_sum['overall']['fail']}")
    print(f"Combined Local executed={comb_sum['executed']} pass={comb_sum['overall']['pass']} fail={comb_sum['overall']['fail']} not_run={comb_sum['not_run']}")
    print(f"Paired Local vs Cloud: count={len(paired_rows)} local_pass={local_pass} cloud_pass={cloud_pass}")


if __name__ == "__main__":
    main()
