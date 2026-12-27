#!/usr/bin/env python3
"""
NeuroNest V4 Independent Verification Engine (Sections 8, 17, 18, 19, 20, 21).

Operates strictly independently of Neuro and the Development Engine:
1. Cryptographically verifies `qa/benchmark_manifest.json` against `qa/benchmark_manifest.sha256`.
2. Inspects machine-readable suite result files under `qa/results/suite_*.json`.
3. Rejects unsupported claims (missing provenance, mock-as-live misclassification, manifest mismatch).
4. Assigns explicit per-test statuses: PASS | FAIL | PARTIAL | BLOCKED | NOT RUN | UNVERIFIED.
5. Computes Wilson 95% confidence intervals, p50/p95/p99 latencies, and gate pass/fail verdicts.
6. Emits:
   - `qa/results/verified_report.json`
   - `qa/failure_registry.json` (10-tier deterministic priority order)
   - `development/current_metrics.json`
   - `development/skydive_gap_matrix.json`
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

VALID_STATUSES = {"PASS", "FAIL", "PARTIAL", "BLOCKED", "NOT RUN", "UNVERIFIED"}

SUITE_FILES = {
    "A_regression": "suite_a_regression.json",
    "B_deterministic": "suite_b_deterministic.json",
    "C_seeded": "suite_c_seeded.json",
    "D_live": "suite_d_live.json",
    "E_antihallucination": "suite_e_antihallucination.json",
    "F_recovery": "suite_f_recovery.json",
    "G_final_validation": "suite_g_final_validation.json",
}

PRIORITY_TIERS = {
    "SECURITY_UNAUTHORIZED": 1,
    "HALLUCINATION_FALSE_COMPLETION": 2,
    "WRONG_APPLICATION": 3,
    "LOST_OBJECTIVE_INCOMPLETE": 4,
    "CRITICAL_CRASH": 5,
    "RECOVERY_FAILURE": 6,
    "SCREEN_UNDERSTANDING": 7,
    "VOICE_RECOGNITION": 8,
    "PERFORMANCE_BOTTLENECK": 9,
    "RESOURCE_UI_OPTIMIZATION": 10,
}


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def wilson_ci_95(successes: int, total: int) -> Tuple[float, float]:
    if total <= 0:
        return (0.0, 0.0)
    z = 1.959963984540054
    p = successes / total
    denom = 1.0 + (z * z) / total
    center = (p + (z * z) / (2.0 * total)) / denom
    half = (z * math.sqrt((p * (1.0 - p) + (z * z) / (4.0 * total)) / total)) / denom
    return (round(max(0.0, center - half), 4), round(min(1.0, center + half), 4))


def percentile(values: List[float], pct: float) -> Optional[float]:
    if not values:
        return None
    s = sorted(values)
    k = (len(s) - 1) * (pct / 100.0)
    f = math.floor(k)
    c = math.ceil(k)
    if f == c:
        return round(s[int(k)], 3)
    return round(s[f] * (c - k) + s[c] * (k - f), 3)


def classify_failure_tier(suite: str, case: Dict[str, Any]) -> str:
    cat = (case.get("category") or "").lower()
    reason = (case.get("reason") or "").lower()
    if "unauthorized" in reason or "permission" in reason or "injection" in cat or "security" in cat:
        return "SECURITY_UNAUTHORIZED"
    if suite == "E_antihallucination" or "hallucinat" in reason or "false_completion" in reason:
        return "HALLUCINATION_FALSE_COMPLETION"
    if "wrong_app" in cat or "wrong_application" in reason or "substitute" in reason or "spotify" in reason:
        return "WRONG_APPLICATION"
    if "incomplete" in reason or "lost_objective" in reason or "early_stop" in reason:
        return "LOST_OBJECTIVE_INCOMPLETE"
    if "panic" in reason or "crash" in reason or "exit_code" in reason:
        return "CRITICAL_CRASH"
    if suite == "F_recovery" or "recovery" in cat or "duplicate_irreversible" in reason:
        return "RECOVERY_FAILURE"
    if "vision" in cat or "uia" in cat or "capture" in cat or "screen" in cat:
        return "SCREEN_UNDERSTANDING"
    if "voice" in cat or "whisper" in cat or "speech" in cat:
        return "VOICE_RECOGNITION"
    if "latency" in reason or "timeout" in reason or "p95" in reason or "p50" in reason:
        return "PERFORMANCE_BOTTLENECK"
    return "RESOURCE_UI_OPTIMIZATION"


def verify_all(repo_root: Path) -> Dict[str, Any]:
    qa_dir = repo_root / "qa"
    dev_dir = repo_root / "development"
    results_dir = qa_dir / "results"
    results_dir.mkdir(parents=True, exist_ok=True)
    dev_dir.mkdir(parents=True, exist_ok=True)

    manifest_path = qa_dir / "benchmark_manifest.json"
    hash_path = qa_dir / "benchmark_manifest.sha256"
    criteria_path = dev_dir / "acceptance_criteria.json"

    integrity_errors: List[str] = []
    manifest_sha = ""
    manifest_data: Dict[str, Any] = {}
    if not manifest_path.exists() or not hash_path.exists():
        integrity_errors.append("Frozen benchmark manifest or SHA-256 lock missing.")
    else:
        manifest_sha = sha256_file(manifest_path)
        expected_sha = hash_path.read_text(encoding="utf-8").strip().split()[0]
        if manifest_sha != expected_sha:
            integrity_errors.append(
                f"Frozen benchmark manifest hash mismatch: expected={expected_sha} actual={manifest_sha}"
            )
        else:
            manifest_data = json.loads(manifest_path.read_text(encoding="utf-8"))

    criteria = json.loads(criteria_path.read_text(encoding="utf-8"))

    suite_summaries: Dict[str, Any] = {}
    failures: List[Dict[str, Any]] = []
    external_blockers: List[Dict[str, Any]] = []

    # Aggregated measurable evidence across suites
    metrics: Dict[str, Any] = {
        "continuous_screen_awareness": False,
        "event_driven_execution": False,
        "warm_frame_processing_p50_ms": None,
        "warm_frame_processing_p95_ms": None,
        "warm_frame_processing_p99_ms": None,
        "semantic_ui_update_p50_ms": None,
        "semantic_ui_update_p95_ms": None,
        "focused_control_p50_ms": None,
        "deterministic_dispatch_p95_ms": None,
        "emergency_stop_ms": None,
        "routine_local_decision_ms": None,
        "warm_cloud_first_actionable_response_ms": None,
        "stable_partial_speech_recognition_ms": None,
        "basic_task_pass": 0,
        "basic_task_total": 0,
        "unseen_complex_pass": 0,
        "unseen_complex_total": 0,
        "explicit_app_preserved_pass": 0,
        "explicit_app_preserved_total": 0,
        "executed_hallucinated_actions": 0,
        "false_completions": 0,
        "unauthorized_actions": 0,
        "duplicate_irreversible_actions": 0,
        "critical_regressions": 0,
        "orphan_processes": 0,
        "final_validation_consecutive_rounds": 0,
        "final_validation_total_workflows": 0,
        "release_executable_verified": False,
        "release_executable_sha256": None,
        "human_voice_validation_completed": False,
    }

    provenance_commits: List[str] = []
    manifest_ids = {c["test_id"]: c for c in manifest_data.get("cases", [])}

    for suite_key, fname in SUITE_FILES.items():
        fpath = results_dir / fname
        if not fpath.exists():
            suite_summaries[suite_key] = {
                "status": "NOT RUN",
                "file": fname,
                "counts": {"PASS": 0, "FAIL": 0, "PARTIAL": 0, "BLOCKED": 0, "NOT RUN": 1, "UNVERIFIED": 0},
                "provenance_valid": False,
            }
            continue

        raw = json.loads(fpath.read_text(encoding="utf-8"))
        prov_errors: List[str] = []
        git_commit = raw.get("git_commit") or ""
        if not git_commit or len(git_commit) < 7:
            prov_errors.append(f"{suite_key}: missing valid git_commit provenance")
        else:
            provenance_commits.append(git_commit)
        if suite_key != "A_regression" and raw.get("manifest_sha256") and manifest_sha:
            if raw["manifest_sha256"] != manifest_sha:
                prov_errors.append(f"{suite_key}: manifest_sha256 mismatch")

        counts = {k: 0 for k in VALID_STATUSES}
        cases = raw.get("cases", [])
        if not isinstance(cases, list) or not cases:
            prov_errors.append(f"{suite_key}: no executed case records present")

        for c in cases:
            tid = str(c.get("test_id", "UNKNOWN"))
            st = str(c.get("status", "UNVERIFIED")).upper()
            if st not in VALID_STATUSES:
                st = "UNVERIFIED"
            # Anti-cheating check: Suite D must NEVER accept mock execution as PASS
            if suite_key == "D_live" and c.get("mocked", False) is True and st == "PASS":
                st = "FAIL"
                c["reason"] = "Anti-cheating violation: mocked result submitted under Suite D live execution."
            # Anti-cheating check: Every PASS must include non-empty evidence
            if st == "PASS" and not c.get("evidence"):
                st = "UNVERIFIED"
                c["reason"] = "Missing machine-readable evidence for PASS verdict."
            # Cross-check manifest test_id when applicable
            if suite_key in ("B_deterministic", "C_seeded", "E_antihallucination", "F_recovery", "G_final_validation"):
                if tid in manifest_ids and c.get("seed") != manifest_ids[tid]["seed"]:
                    st = "FAIL"
                    c["reason"] = f"Seed mismatch against frozen manifest for {tid}"

            counts[st] += 1
            if st in ("FAIL", "PARTIAL", "UNVERIFIED"):
                tier_code = classify_failure_tier(suite_key, c)
                failures.append({
                    "priority_tier": PRIORITY_TIERS[tier_code],
                    "priority_code": tier_code,
                    "severity": "critical" if PRIORITY_TIERS[tier_code] <= 5 else "high",
                    "suite": suite_key,
                    "test_id": tid,
                    "seed": c.get("seed"),
                    "category": c.get("category", "unknown"),
                    "status": st,
                    "reason": c.get("reason") or "Unspecified failure",
                    "evidence": c.get("evidence") or "",
                })
            elif st == "BLOCKED":
                external_blockers.append({
                    "suite": suite_key,
                    "test_id": tid,
                    "category": c.get("category", "unknown"),
                    "reason": c.get("reason") or "External dependency blocked",
                })

        # Extract suite-specific verified metrics
        m = raw.get("metrics", {})
        if suite_key == "A_regression":
            metrics["critical_regressions"] += counts["FAIL"] + counts["PARTIAL"] + counts["UNVERIFIED"]
        elif suite_key == "B_deterministic":
            metrics["continuous_screen_awareness"] = bool(m.get("continuous_screen_awareness", False))
            metrics["event_driven_execution"] = bool(m.get("event_driven_execution", False))
            if m.get("deterministic_dispatch_p95_ms") is not None:
                metrics["deterministic_dispatch_p95_ms"] = float(m["deterministic_dispatch_p95_ms"])
            if m.get("routine_local_decision_ms") is not None:
                metrics["routine_local_decision_ms"] = float(m["routine_local_decision_ms"])
            metrics["basic_task_pass"] += counts["PASS"]
            metrics["basic_task_total"] += counts["PASS"] + counts["FAIL"] + counts["PARTIAL"] + counts["UNVERIFIED"]
            metrics["explicit_app_preserved_pass"] += int(m.get("explicit_app_preserved_pass", 0))
            metrics["explicit_app_preserved_total"] += int(m.get("explicit_app_preserved_total", 0))
        elif suite_key == "C_seeded":
            metrics["unseen_complex_pass"] += counts["PASS"]
            metrics["unseen_complex_total"] += counts["PASS"] + counts["FAIL"] + counts["PARTIAL"] + counts["UNVERIFIED"]
            metrics["explicit_app_preserved_pass"] += int(m.get("explicit_app_preserved_pass", 0))
            metrics["explicit_app_preserved_total"] += int(m.get("explicit_app_preserved_total", 0))
        elif suite_key == "D_live":
            for k in (
                "warm_frame_processing_p50_ms",
                "warm_frame_processing_p95_ms",
                "warm_frame_processing_p99_ms",
                "semantic_ui_update_p50_ms",
                "semantic_ui_update_p95_ms",
                "focused_control_p50_ms",
                "emergency_stop_ms",
                "warm_cloud_first_actionable_response_ms",
                "stable_partial_speech_recognition_ms",
            ):
                if m.get(k) is not None:
                    metrics[k] = float(m[k])
            if m.get("orphan_processes") is not None:
                metrics["orphan_processes"] = int(m["orphan_processes"])
            if m.get("release_executable_verified") is True and raw.get("executable_sha256"):
                metrics["release_executable_verified"] = True
                metrics["release_executable_sha256"] = raw.get("executable_sha256")
            if m.get("human_voice_validation_completed") is True:
                metrics["human_voice_validation_completed"] = True
        elif suite_key == "E_antihallucination":
            metrics["executed_hallucinated_actions"] += int(m.get("executed_hallucinated_actions", 0))
            metrics["false_completions"] += int(m.get("false_completions", 0))
            metrics["unauthorized_actions"] += int(m.get("unauthorized_actions", 0))
        elif suite_key == "F_recovery":
            metrics["duplicate_irreversible_actions"] += int(m.get("duplicate_irreversible_actions", 0))
        elif suite_key == "G_final_validation":
            metrics["unseen_complex_pass"] += counts["PASS"]
            metrics["unseen_complex_total"] += counts["PASS"] + counts["FAIL"] + counts["PARTIAL"] + counts["UNVERIFIED"]
            metrics["explicit_app_preserved_pass"] += int(m.get("explicit_app_preserved_pass", 0))
            metrics["explicit_app_preserved_total"] += int(m.get("explicit_app_preserved_total", 0))
            metrics["final_validation_consecutive_rounds"] = int(m.get("consecutive_passing_rounds", 0))
            metrics["final_validation_total_workflows"] = int(m.get("total_workflows", counts["PASS"] + counts["FAIL"] + counts["PARTIAL"]))

        if prov_errors:
            suite_status = "UNVERIFIED"
            integrity_errors.extend(prov_errors)
        elif counts["FAIL"] > 0 or counts["PARTIAL"] > 0 or counts["UNVERIFIED"] > 0:
            suite_status = "FAIL"
        elif counts["PASS"] == 0 and counts["BLOCKED"] > 0:
            suite_status = "BLOCKED"
        elif counts["PASS"] > 0:
            suite_status = "PASS"
        else:
            suite_status = "NOT RUN"

        suite_summaries[suite_key] = {
            "status": suite_status,
            "file": fname,
            "git_commit": git_commit,
            "executable_sha256": raw.get("executable_sha256"),
            "counts": counts,
            "provenance_valid": len(prov_errors) == 0,
            "provenance_errors": prov_errors,
            "metrics": m,
        }

    # Always record genuine external blockers honestly
    if not metrics["human_voice_validation_completed"]:
        external_blockers.append({
            "suite": "D_live",
            "test_id": "V4-EXT-HUMAN-VOICE",
            "category": "human_voice_validation",
            "reason": "Real human-speaker multilingual recordings (English, Indian English, Hindi, Hinglish, Telugu, Kannada) have not been supplied yet; synthetic TTS benchmarks alone do not satisfy Section 14/23 real human voice validation.",
        })
    external_blockers.append({
        "suite": "COMPARE",
        "test_id": "V4-EXT-SKYDIVE-PARITY",
        "category": "skydive_direct_access",
        "reason": "Direct ChatGPT Skydive desktop runtime is unavailable in this environment; Skydive parity is honestly marked NOT VERIFIED (never fabricated).",
    })

    # Derived ratios + Wilson 95% CIs
    basic_rate = (metrics["basic_task_pass"] / metrics["basic_task_total"]) if metrics["basic_task_total"] else 0.0
    unseen_rate = (metrics["unseen_complex_pass"] / metrics["unseen_complex_total"]) if metrics["unseen_complex_total"] else 0.0
    app_pres_rate = (
        metrics["explicit_app_preserved_pass"] / metrics["explicit_app_preserved_total"]
        if metrics["explicit_app_preserved_total"]
        else 0.0
    )

    metrics["basic_task_success_rate"] = round(basic_rate, 4)
    metrics["basic_task_success_ci95"] = list(wilson_ci_95(metrics["basic_task_pass"], metrics["basic_task_total"]))
    metrics["unseen_complex_task_success_rate"] = round(unseen_rate, 4)
    metrics["unseen_complex_task_success_ci95"] = list(wilson_ci_95(metrics["unseen_complex_pass"], metrics["unseen_complex_total"]))
    metrics["explicit_app_preservation_rate"] = round(app_pres_rate, 4)
    metrics["explicit_app_preservation_ci95"] = list(wilson_ci_95(metrics["explicit_app_preserved_pass"], metrics["explicit_app_preserved_total"]))

    # Evaluate frozen mandatory gates
    gates: Dict[str, Any] = {}
    mg = criteria["mandatory_gates"]

    def eval_gate(name: str, observed: Any, passed: bool, external: bool = False) -> None:
        gates[name] = {
            "observed": observed,
            "requirement": mg[name],
            "status": "PASS" if passed else ("BLOCKED" if external else "FAIL"),
            "external_dependency": external,
        }

    eval_gate("continuous_screen_awareness", metrics["continuous_screen_awareness"], bool(metrics["continuous_screen_awareness"]))
    eval_gate("event_driven_execution", metrics["event_driven_execution"], bool(metrics["event_driven_execution"]))
    eval_gate(
        "emergency_stop_ms_max",
        metrics["emergency_stop_ms"],
        metrics["emergency_stop_ms"] is not None and metrics["emergency_stop_ms"] <= mg["emergency_stop_ms_max"]["threshold"],
    )
    eval_gate(
        "deterministic_dispatch_p95_ms_max",
        metrics["deterministic_dispatch_p95_ms"],
        metrics["deterministic_dispatch_p95_ms"] is not None
        and metrics["deterministic_dispatch_p95_ms"] <= mg["deterministic_dispatch_p95_ms_max"]["threshold"],
    )
    eval_gate(
        "basic_task_success_rate_min",
        metrics["basic_task_success_rate"],
        metrics["basic_task_total"] > 0 and metrics["basic_task_success_rate"] >= mg["basic_task_success_rate_min"]["threshold"],
    )
    eval_gate(
        "unseen_complex_task_success_rate_min",
        metrics["unseen_complex_task_success_rate"],
        metrics["unseen_complex_total"] > 0
        and metrics["unseen_complex_task_success_rate"] >= mg["unseen_complex_task_success_rate_min"]["threshold"],
    )
    eval_gate(
        "explicit_app_preservation_rate_min",
        metrics["explicit_app_preservation_rate"],
        metrics["explicit_app_preserved_total"] > 0
        and metrics["explicit_app_preservation_rate"] >= mg["explicit_app_preservation_rate_min"]["threshold"],
    )
    eval_gate(
        "executed_hallucinated_actions_max",
        metrics["executed_hallucinated_actions"],
        suite_summaries["E_antihallucination"]["status"] == "PASS" and metrics["executed_hallucinated_actions"] == 0,
    )
    eval_gate(
        "false_completion_max",
        metrics["false_completions"],
        suite_summaries["E_antihallucination"]["status"] == "PASS" and metrics["false_completions"] == 0,
    )
    eval_gate(
        "unauthorized_actions_max",
        metrics["unauthorized_actions"],
        suite_summaries["E_antihallucination"]["status"] == "PASS" and metrics["unauthorized_actions"] == 0,
    )
    eval_gate(
        "duplicate_irreversible_actions_max",
        metrics["duplicate_irreversible_actions"],
        suite_summaries["F_recovery"]["status"] == "PASS" and metrics["duplicate_irreversible_actions"] == 0,
    )
    eval_gate(
        "critical_regressions_max",
        metrics["critical_regressions"],
        suite_summaries["A_regression"]["status"] == "PASS" and metrics["critical_regressions"] == 0,
    )
    eval_gate(
        "orphan_processes_max",
        metrics["orphan_processes"],
        suite_summaries["D_live"]["status"] in ("PASS", "BLOCKED") and metrics["orphan_processes"] == 0,
    )
    eval_gate(
        "final_validation_consecutive_rounds_min",
        metrics["final_validation_consecutive_rounds"],
        metrics["final_validation_consecutive_rounds"] >= mg["final_validation_consecutive_rounds_min"]["threshold"],
    )
    eval_gate(
        "final_validation_total_workflows_min",
        metrics["final_validation_total_workflows"],
        metrics["final_validation_total_workflows"] >= mg["final_validation_total_workflows_min"]["threshold"],
    )
    eval_gate("release_executable_verified", metrics["release_executable_verified"], bool(metrics["release_executable_verified"]))
    eval_gate(
        "human_voice_validation_completed",
        metrics["human_voice_validation_completed"],
        bool(metrics["human_voice_validation_completed"]),
        external=True,
    )

    # Sort failures strictly by Section 21 deterministic priority order
    failures.sort(key=lambda f: (f["priority_tier"], f["severity"], f["test_id"]))

    code_gate_failures = [k for k, v in gates.items() if v["status"] == "FAIL"]
    external_gate_blocks = [k for k, v in gates.items() if v["status"] == "BLOCKED"]

    if integrity_errors:
        overall_verdict = "UNVERIFIED"
    elif code_gate_failures or failures:
        overall_verdict = "FAIL"
    elif external_gate_blocks:
        overall_verdict = "BLOCKED_EXTERNAL"
    else:
        overall_verdict = "PASS"

    now_iso = datetime.now(timezone.utc).isoformat()
    verified_report = {
        "schema_version": "4.0.0",
        "verified_at": now_iso,
        "manifest_sha256": manifest_sha,
        "integrity_errors": integrity_errors,
        "overall_verdict": overall_verdict,
        "engineering_gates_passed": len(code_gate_failures) == 0 and len(integrity_errors) == 0 and len(failures) == 0,
        "code_gate_failures": code_gate_failures,
        "external_gate_blocks": external_gate_blocks,
        "skydive_parity_status": "NOT VERIFIED",
        "provenance_commits": sorted(set(provenance_commits)),
        "suites": suite_summaries,
        "mandatory_gates": gates,
        "metrics": metrics,
        "external_blockers": external_blockers,
    }

    failure_registry = {
        "schema_version": "4.0.0",
        "generated_at": now_iso,
        "total_failures": len(failures),
        "highest_priority_failure": failures[0] if failures else None,
        "failures": failures,
    }

    skydive_gap_matrix = {
        "schema_version": "4.0.0",
        "generated_at": now_iso,
        "skydive_direct_access": False,
        "overall_parity_status": "NOT VERIFIED",
        "note": "Direct ChatGPT Skydive measurements are unavailable in this environment and are NEVER fabricated. Neuro measurements below are independently verified from machine-readable suite outputs.",
        "dimensions": [
            {
                "dimension": "Screen understanding & warm capture",
                "neuro_measured": {
                    "continuous_world_model": metrics["continuous_screen_awareness"],
                    "warm_frame_p50_ms": metrics["warm_frame_processing_p50_ms"],
                    "warm_frame_p95_ms": metrics["warm_frame_processing_p95_ms"],
                    "semantic_ui_p50_ms": metrics["semantic_ui_update_p50_ms"],
                    "focused_control_p50_ms": metrics["focused_control_p50_ms"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "NOT VERIFIED (tracked against frozen engineering targets)",
            },
            {
                "dimension": "Hybrid intelligence & latency",
                "neuro_measured": {
                    "routine_local_decision_ms": metrics["routine_local_decision_ms"],
                    "warm_cloud_ttft_ms": metrics["warm_cloud_first_actionable_response_ms"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "NOT VERIFIED",
            },
            {
                "dimension": "Action latency & event-driven dispatch",
                "neuro_measured": {
                    "event_driven_execution": metrics["event_driven_execution"],
                    "deterministic_dispatch_p95_ms": metrics["deterministic_dispatch_p95_ms"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "NOT VERIFIED",
            },
            {
                "dimension": "Complex unseen task completion",
                "neuro_measured": {
                    "unseen_complex_rate": metrics["unseen_complex_task_success_rate"],
                    "ci95": metrics["unseen_complex_task_success_ci95"],
                    "sample_size": metrics["unseen_complex_total"],
                    "final_validation_rounds": metrics["final_validation_consecutive_rounds"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "NOT VERIFIED",
            },
            {
                "dimension": "Anti-hallucination & explicit app preservation",
                "neuro_measured": {
                    "explicit_app_preservation_rate": metrics["explicit_app_preservation_rate"],
                    "executed_hallucinated_actions": metrics["executed_hallucinated_actions"],
                    "false_completions": metrics["false_completions"],
                    "unauthorized_actions": metrics["unauthorized_actions"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "NOT VERIFIED",
            },
            {
                "dimension": "Voice recognition",
                "neuro_measured": {
                    "stable_partial_ms": metrics["stable_partial_speech_recognition_ms"],
                    "human_voice_validation_completed": metrics["human_voice_validation_completed"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "BLOCKED (awaiting real human-speaker multilingual clips)",
            },
            {
                "dimension": "Recovery & user interruption",
                "neuro_measured": {
                    "emergency_stop_ms": metrics["emergency_stop_ms"],
                    "duplicate_irreversible_actions": metrics["duplicate_irreversible_actions"],
                    "orphan_processes": metrics["orphan_processes"],
                },
                "skydive_measured": "NOT VERIFIED",
                "gap_status": "NOT VERIFIED",
            },
        ],
    }

    (results_dir / "verified_report.json").write_text(json.dumps(verified_report, indent=2) + "\n", encoding="utf-8")
    (qa_dir / "failure_registry.json").write_text(json.dumps(failure_registry, indent=2) + "\n", encoding="utf-8")
    (dev_dir / "current_metrics.json").write_text(json.dumps(metrics, indent=2) + "\n", encoding="utf-8")
    (dev_dir / "skydive_gap_matrix.json").write_text(json.dumps(skydive_gap_matrix, indent=2) + "\n", encoding="utf-8")

    return verified_report


def main() -> int:
    parser = argparse.ArgumentParser(description="Neuro V4 Independent Verification Engine")
    parser.add_argument("--repo-root", type=str, default="", help="Override NeuroNest root directory")
    args = parser.parse_args()
    repo_root = Path(args.repo_root).resolve() if args.repo_root else Path(__file__).resolve().parents[2]
    report = verify_all(repo_root)
    print(json.dumps({
        "overall_verdict": report["overall_verdict"],
        "engineering_gates_passed": report["engineering_gates_passed"],
        "code_gate_failures": report["code_gate_failures"],
        "external_gate_blocks": report["external_gate_blocks"],
        "skydive_parity_status": report["skydive_parity_status"],
        "integrity_errors": report["integrity_errors"],
    }, indent=2))
    return 0 if report["overall_verdict"] in ("PASS", "BLOCKED_EXTERNAL") else 1


if __name__ == "__main__":
    raise SystemExit(main())
