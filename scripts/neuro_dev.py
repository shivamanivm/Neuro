#!/usr/bin/env python3
"""
NeuroNest V4 Deterministic Development & Verification Controller (`neuro-dev`).

Manages the 14-state machine strictly from machine-readable build & verification outputs:
  INITIALIZE -> BASELINE -> BUILD -> REGRESSION_TEST -> DETERMINISTIC_TEST -> LIVE_TEST
  -> INDEPENDENT_VERIFICATION -> COMPARE -> ROOT_CAUSE_ANALYSIS -> UPGRADE -> REBUILD
  -> FINAL_VALIDATION -> COMPLETED | BLOCKED

Commands:
  neuro-dev baseline
  neuro-dev test [--suite A|B|C|D|E|F|G|all]
  neuro-dev verify
  neuro-dev compare
  neuro-dev replay --test-id ID --seed SEED
  neuro-dev status
  neuro-dev resume
  neuro-dev run-until-accepted
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

MANDATORY_STATES = [
    "INITIALIZE",
    "BASELINE",
    "BUILD",
    "REGRESSION_TEST",
    "DETERMINISTIC_TEST",
    "LIVE_TEST",
    "INDEPENDENT_VERIFICATION",
    "COMPARE",
    "ROOT_CAUSE_ANALYSIS",
    "UPGRADE",
    "REBUILD",
    "FINAL_VALIDATION",
    "COMPLETED",
    "BLOCKED",
]

REPO_ROOT = Path(__file__).resolve().parents[1]
QA_DIR = REPO_ROOT / "qa"
DEV_DIR = REPO_ROOT / "development"
RESULTS_DIR = QA_DIR / "results"
CHECKPOINTS_DIR = DEV_DIR / "checkpoints"
STATE_PATH = DEV_DIR / "development_state.json"
BASELINE_METRICS_PATH = DEV_DIR / "baseline_metrics.json"
CURRENT_METRICS_PATH = DEV_DIR / "current_metrics.json"
CARGO_TARGET_DIR = REPO_ROOT.parent / "build"

EXISTING_REGRESSION_TESTS = [
    "milestone1_regressions",
    "milestone2_controller",
    "milestone3_grounding",
    "milestone4_accessibility",
    "milestone5_unseen_suite",
    "neuro_multistep_reliability_suite",
    "neuro_general_computer_use_suite",
    "openultron_openjarvis_integration_suite",
]


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def git_head() -> str:
    r = subprocess.run(
        ["git", "-C", str(REPO_ROOT), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    return r.stdout.strip() or "unknown"


def sha256_file(path: Path) -> Optional[str]:
    if not path.exists():
        return None
    return hashlib.sha256(path.read_bytes()).hexdigest()


def cargo_env() -> Dict[str, str]:
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(CARGO_TARGET_DIR)
    env["NEURONEST_V4_RESULTS_DIR"] = str(RESULTS_DIR)
    env["NEURONEST_V4_MANIFEST_PATH"] = str(QA_DIR / "benchmark_manifest.json")
    manifest_sha = sha256_file(QA_DIR / "benchmark_manifest.json")
    if manifest_sha:
        env["NEURONEST_V4_MANIFEST_SHA256"] = manifest_sha
    env["NEURONEST_V4_GIT_COMMIT"] = git_head()
    rel_exe = CARGO_TARGET_DIR / "release" / "neuronest.exe"
    inst_exe = Path(os.environ.get("LOCALAPPDATA", "")) / "NeuroNest" / "neuronest.exe"
    exe = rel_exe if rel_exe.exists() else inst_exe
    if exe.exists():
        env["NEURONEST_V4_RELEASE_EXE"] = str(exe)
        h = sha256_file(exe)
        if h:
            env["NEURONEST_V4_RELEASE_SHA256"] = h
    return env


def load_state() -> Dict[str, Any]:
    DEV_DIR.mkdir(parents=True, exist_ok=True)
    CHECKPOINTS_DIR.mkdir(parents=True, exist_ok=True)
    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    if STATE_PATH.exists():
        return json.loads(STATE_PATH.read_text(encoding="utf-8"))
    st = {
        "schema_version": "4.0.0",
        "state": "INITIALIZE",
        "cycle": 0,
        "created_at": utc_now(),
        "updated_at": utc_now(),
        "git_commit": git_head(),
        "manifest_sha256": sha256_file(QA_DIR / "benchmark_manifest.json"),
        "history": [],
        "external_blockers": [],
        "highest_priority_failure": None,
        "engineering_gates_passed": False,
        "skydive_parity_status": "NOT VERIFIED",
    }
    save_state(st)
    return st


def save_state(st: Dict[str, Any]) -> None:
    st["updated_at"] = utc_now()
    st["git_commit"] = git_head()
    STATE_PATH.write_text(json.dumps(st, indent=2) + "\n", encoding="utf-8")


def transition(st: Dict[str, Any], new_state: str, note: str) -> None:
    assert new_state in MANDATORY_STATES, f"Invalid state: {new_state}"
    prev = st.get("state")
    st["state"] = new_state
    st.setdefault("history", []).append({
        "at": utc_now(),
        "from": prev,
        "to": new_state,
        "cycle": st.get("cycle", 0),
        "note": note,
    })
    st["history"] = st["history"][-100:]
    save_state(st)


def write_checkpoint(st: Dict[str, Any], tag: str) -> Path:
    ts = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    cp = CHECKPOINTS_DIR / f"checkpoint_c{st.get('cycle', 0)}_{tag}_{ts}.json"
    cp.write_text(json.dumps(st, indent=2) + "\n", encoding="utf-8")
    return cp


def run_cmd(cmd: List[str], cwd: Path = REPO_ROOT, env: Optional[Dict[str, str]] = None, timeout: int = 900) -> Tuple[int, str, str, float]:
    t0 = time.perf_counter()
    p = subprocess.run(cmd, cwd=str(cwd), env=env, capture_output=True, text=True, timeout=timeout, check=False)
    return p.returncode, p.stdout, p.stderr, (time.perf_counter() - t0) * 1000.0


def ensure_frozen_manifest() -> str:
    gen = QA_DIR / "scenario_generator" / "generator.py"
    if not (QA_DIR / "benchmark_manifest.json").exists():
        rc, out, err, _ = run_cmd([sys.executable, str(gen), "--generate-manifest"])
        if rc != 0:
            raise RuntimeError(f"Manifest generation failed: {err or out}")
    rc, out, err, _ = run_cmd([sys.executable, str(gen), "--verify-manifest"])
    if rc != 0:
        raise RuntimeError(f"Frozen manifest verification failed: {err or out}")
    return sha256_file(QA_DIR / "benchmark_manifest.json") or ""


def run_build(st: Dict[str, Any]) -> bool:
    transition(st, "BUILD", "Running cargo check --workspace --all-targets --offline")
    env = cargo_env()
    rc, out, err, dur = run_cmd(["cargo", "check", "--workspace", "--all-targets", "--offline"], env=env)
    if rc != 0:
        print(f"[BUILD FAIL] ({dur:.0f} ms)\n{err[-2000:]}")
        return False
    print(f"[BUILD PASS] cargo check clean in {dur:.0f} ms")
    return True


def run_suite_a(env: Dict[str, str]) -> bool:
    cases: List[Dict[str, Any]] = []
    all_ok = True

    # 1. Library unit tests
    rc, out, err, dur = run_cmd(["cargo", "test", "--offline", "--lib"], env=env)
    ok = rc == 0
    all_ok = all_ok and ok
    lib_summary = next((ln.strip() for ln in reversed(out.splitlines()) if "test result:" in ln), "")
    cases.append({
        "test_id": "V4-A-RUST-LIB",
        "category": "rust_lib_regression",
        "status": "PASS" if ok else "FAIL",
        "duration_ms": round(dur, 1),
        "evidence": lib_summary or f"exit_code={rc}",
        "reason": "" if ok else err[-600:],
    })

    # 2. All 8 preserved integration regression suites
    for suite_name in EXISTING_REGRESSION_TESTS:
        rc, out, err, dur = run_cmd(["cargo", "test", "--offline", "--test", suite_name], env=env)
        ok = rc == 0
        all_ok = all_ok and ok
        summary_line = next((ln for ln in reversed(out.splitlines()) if "test result:" in ln), out[-120:] if out else "")
        cases.append({
            "test_id": f"V4-A-INT-{suite_name}",
            "category": "rust_integration_regression",
            "status": "PASS" if ok else "FAIL",
            "duration_ms": round(dur, 1),
            "evidence": summary_line.strip() or f"exit_code={rc}",
            "reason": "" if ok else err[-600:],
        })

    # 3. Frontend TypeScript/Vite build check
    fe_cmd = ["npm.cmd", "--prefix", "frontend", "run", "build"] if os.name == "nt" else ["npm", "--prefix", "frontend", "run", "build"]
    rc, out, err, dur = run_cmd(fe_cmd, env=env)
    ok = rc == 0
    all_ok = all_ok and ok
    cases.append({
        "test_id": "V4-A-FRONTEND-BUILD",
        "category": "frontend_regression",
        "status": "PASS" if ok else "FAIL",
        "duration_ms": round(dur, 1),
        "evidence": "vite production bundle built cleanly" if ok else f"exit_code={rc}",
        "reason": "" if ok else err[-600:],
    })

    payload = {
        "suite": "A_regression",
        "recorded_at": utc_now(),
        "git_commit": git_head(),
        "manifest_sha256": env.get("NEURONEST_V4_MANIFEST_SHA256", ""),
        "cases": cases,
        "metrics": {
            "suites_total": len(cases),
            "suites_passed": sum(1 for c in cases if c["status"] == "PASS"),
        },
    }
    (RESULTS_DIR / "suite_a_regression.json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print(f"[SUITE A] {payload['metrics']['suites_passed']}/{payload['metrics']['suites_total']} passed")
    return all_ok


def run_rust_v4_suite(test_target: str, label: str, env: Dict[str, str], include_ignored: bool = False, release: bool = False) -> bool:
    cmd = ["cargo", "test", "--offline"]
    if release:
        cmd.append("--release")
    cmd += ["--test", test_target, "--", "--nocapture"]
    if include_ignored:
        cmd.append("--include-ignored")
    rc, out, err, dur = run_cmd(cmd, env=env)
    print(f"[{label}] exit={rc} ({dur:.0f} ms)")
    if rc != 0:
        print((out + "\n" + err)[-1800:])
    return rc == 0


def run_verify(st: Dict[str, Any]) -> Dict[str, Any]:
    transition(st, "INDEPENDENT_VERIFICATION", "Running independent verify_results.py")
    verifier = QA_DIR / "verification" / "verify_results.py"
    rc, out, err, _ = run_cmd([sys.executable, str(verifier), "--repo-root", str(REPO_ROOT)])
    report_path = RESULTS_DIR / "verified_report.json"
    if not report_path.exists():
        raise RuntimeError(f"Verifier produced no report (rc={rc}): {err or out}")
    report = json.loads(report_path.read_text(encoding="utf-8"))
    st["engineering_gates_passed"] = bool(report.get("engineering_gates_passed", False))
    st["external_blockers"] = report.get("external_blockers", [])
    st["skydive_parity_status"] = report.get("skydive_parity_status", "NOT VERIFIED")
    fr_path = QA_DIR / "failure_registry.json"
    if fr_path.exists():
        fr = json.loads(fr_path.read_text(encoding="utf-8"))
        st["highest_priority_failure"] = fr.get("highest_priority_failure")
    save_state(st)
    return report


def run_compare(st: Dict[str, Any]) -> Dict[str, Any]:
    transition(st, "COMPARE", "Comparing candidate metrics against frozen baseline and Skydive gap matrix")
    cur = json.loads(CURRENT_METRICS_PATH.read_text(encoding="utf-8")) if CURRENT_METRICS_PATH.exists() else {}
    base = json.loads(BASELINE_METRICS_PATH.read_text(encoding="utf-8")) if BASELINE_METRICS_PATH.exists() else {}
    gap_path = DEV_DIR / "skydive_gap_matrix.json"
    gap = json.loads(gap_path.read_text(encoding="utf-8")) if gap_path.exists() else {}
    comparison = {
        "compared_at": utc_now(),
        "baseline_present": bool(base),
        "baseline_metrics": base,
        "current_metrics": cur,
        "skydive_parity_status": gap.get("overall_parity_status", "NOT VERIFIED"),
    }
    print(json.dumps(comparison, indent=2))
    return comparison


def cmd_test(st: Dict[str, Any], suite: str) -> bool:
    manifest_sha = ensure_frozen_manifest()
    st["manifest_sha256"] = manifest_sha
    env = cargo_env()

    s = suite.upper()
    ok = True
    if s in ("A", "ALL"):
        transition(st, "REGRESSION_TEST", "Executing Suite A existing regressions")
        ok = run_suite_a(env) and ok
    if s in ("B", "C", "E", "F", "ALL"):
        transition(st, "DETERMINISTIC_TEST", f"Executing deterministic/seeded/adversarial/recovery suites ({s})")
    if s in ("B", "ALL"):
        ok = run_rust_v4_suite("neuro_v4_deterministic_suite", "SUITE B", env) and ok
    if s in ("C", "ALL"):
        ok = run_rust_v4_suite("neuro_v4_seeded_suite", "SUITE C", env) and ok
    if s in ("D", "ALL"):
        transition(st, "LIVE_TEST", "Executing Suite D genuine live desktop/hardware/release checks (--release)")
        ok = run_rust_v4_suite("neuro_v4_live_suite", "SUITE D", env, release=True) and ok
    if s in ("E", "ALL"):
        ok = run_rust_v4_suite("neuro_v4_antihallucination_suite", "SUITE E", env) and ok
    if s in ("F", "ALL"):
        ok = run_rust_v4_suite("neuro_v4_recovery_suite", "SUITE F", env) and ok
    if s in ("G", "ALL"):
        transition(st, "FINAL_VALIDATION", "Executing Suite G 5x60 protected independent final validation")
        ok = run_rust_v4_suite("neuro_v4_final_validation", "SUITE G", env) and ok
    save_state(st)
    return ok


def cmd_baseline(st: Dict[str, Any]) -> int:
    st["cycle"] = st.get("cycle", 0) + 1
    transition(st, "BASELINE", "Establishing frozen baseline across Suites A-G")
    if not run_build(st):
        transition(st, "BLOCKED", "Baseline build failed")
        return 1
    cmd_test(st, "ALL")
    report = run_verify(st)
    if CURRENT_METRICS_PATH.exists() and not BASELINE_METRICS_PATH.exists():
        BASELINE_METRICS_PATH.write_text(CURRENT_METRICS_PATH.read_text(encoding="utf-8"), encoding="utf-8")
    write_checkpoint(st, "baseline")
    print(f"[BASELINE] overall_verdict={report['overall_verdict']} engineering_gates_passed={report['engineering_gates_passed']}")
    return 0 if report["engineering_gates_passed"] else 1


def cmd_run_until_accepted(st: Dict[str, Any]) -> int:
    st["cycle"] = st.get("cycle", 0) + 1
    if not run_build(st):
        transition(st, "ROOT_CAUSE_ANALYSIS", "Build failed; manual/agent fix required")
        write_checkpoint(st, "build_failed")
        return 1
    cmd_test(st, "ALL")
    report = run_verify(st)
    run_compare(st)

    if report["overall_verdict"] == "PASS":
        transition(st, "COMPLETED", "All mandatory gates AND external validations passed independently.")
        write_checkpoint(st, "completed")
        return 0
    if report["overall_verdict"] == "BLOCKED_EXTERNAL":
        transition(
            st,
            "BLOCKED",
            "All executable engineering gates passed; genuine external blocker(s) remain: "
            + ", ".join(report.get("external_gate_blocks", [])),
        )
        write_checkpoint(st, "blocked_external")
        return 0
    transition(
        st,
        "ROOT_CAUSE_ANALYSIS",
        "Code-solvable failures remain: " + ", ".join(report.get("code_gate_failures", [])),
    )
    write_checkpoint(st, "needs_upgrade")
    return 1


def main() -> int:
    parser = argparse.ArgumentParser(prog="neuro-dev", description="Neuro V4 Deterministic Development Controller")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("baseline")
    p_test = sub.add_parser("test")
    p_test.add_argument("--suite", default="all", help="A|B|C|D|E|F|G|all")
    sub.add_parser("verify")
    sub.add_parser("compare")
    p_rep = sub.add_parser("replay")
    p_rep.add_argument("--test-id", required=True)
    p_rep.add_argument("--seed", type=int, required=True)
    sub.add_parser("status")
    sub.add_parser("resume")
    sub.add_parser("run-until-accepted")

    args = parser.parse_args()
    st = load_state()

    if args.command == "status":
        print(json.dumps(st, indent=2))
        return 0
    if args.command == "replay":
        gen = QA_DIR / "scenario_generator" / "generator.py"
        rc, out, err, _ = run_cmd([sys.executable, str(gen), "--replay", "--test-id", args.test_id, "--seed", str(args.seed)])
        print(out or err)
        return rc
    if args.command == "baseline":
        return cmd_baseline(st)
    if args.command == "test":
        ok = cmd_test(st, args.suite)
        return 0 if ok else 1
    if args.command == "verify":
        report = run_verify(st)
        print(json.dumps({
            "overall_verdict": report["overall_verdict"],
            "engineering_gates_passed": report["engineering_gates_passed"],
            "code_gate_failures": report["code_gate_failures"],
            "external_gate_blocks": report["external_gate_blocks"],
        }, indent=2))
        return 0 if report["engineering_gates_passed"] else 1
    if args.command == "compare":
        run_compare(st)
        return 0
    if args.command in ("resume", "run-until-accepted"):
        return cmd_run_until_accepted(st)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
