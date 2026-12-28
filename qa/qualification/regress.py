"""Run all Cargo test executables. Keep machine-dependent tests serial.

On Windows use a PowerShell transcript from cargo test --no-run --message-format=json
as input, or let this script ask Cargo for the same inventory. Run doctests separately.
"""
import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import re
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
SERIAL = {
    "local_vlm_live_proof_v2", "runtime_repair_v2_suite", "neuro_v4_live_suite",
    "skydive_seed_93_live_runner", "neuronest_local_ai_e2e", "optimization_upgrades",
    "neuro_v4_final_validation", "milestone4_accessibility", "neuronest_suite",
}
SUMMARY = re.compile(r"test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")


def inventory(path):
    raw = path.read_bytes() if path else subprocess.check_output([
        "cargo", "test", "--locked", "--workspace", "--no-run", "--message-format=json"
    ], cwd=ROOT)
    records = [json.loads(line) for line in raw.decode("utf-16" if raw.startswith(b"\xff\xfe") else "utf8").splitlines()]
    if not records or records[-1].get("reason") != "build-finished" or not records[-1]["success"]:
        raise ValueError("Missing successful Cargo build")
    targets = {}
    for record in records:
        if record.get("executable") and record["profile"]["test"]:
            target = record["target"]
            exe = Path(record["executable"]).resolve(strict=True)
            if not exe.is_relative_to((ROOT / "target").resolve()):
                raise ValueError("Unexpected test executable outside this checkout")
            targets[target["name"] + "/" + target["kind"][0]] = exe
    expected = {p.stem + "/test" for p in (ROOT / "tests").glob("*.rs")}
    if expected - targets.keys():
        raise ValueError(f"Missing integration targets {expected - targets.keys()}")
    return targets


def run(item):
    name, exe = item
    # Cargo provides package metadata to tests that use environment-backed
    # provider configuration. Recreate it when launching binaries directly.
    import tomllib
    package_root = ROOT / "src-tauri" if name.startswith(("neuronest/bin", "neuronest_lib/")) else ROOT
    package = tomllib.loads((package_root / "Cargo.toml").read_text(encoding="utf8"))["package"]
    env = dict(os.environ, CARGO_PKG_NAME=package["name"], CARGO_PKG_VERSION=package["version"],
               CARGO_MANIFEST_DIR=str(package_root), NEURONEST_V4_GIT_COMMIT="89a326f+working-tree")
    start = time.monotonic()
    try:
        result = subprocess.run([exe], cwd=ROOT, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                timeout=300, env=env)
        log = result.stdout.decode("utf-8", errors="replace")
        code = result.returncode
    except subprocess.TimeoutExpired as exc:
        log = (exc.stdout or b"").decode("utf8", errors="replace")
        code = None
    summaries = SUMMARY.findall(log)
    counts = list(map(int, summaries[-1])) if summaries else [None] * 3
    failed = re.findall(r"^test (.+?) \.\.\. FAILED$", log, re.M)
    record = dict(target=name, elapsed_s=round(time.monotonic()-start, 3), exit=code,
                  passed=counts[0], failed=counts[1], ignored=counts[2], failures=failed)
    print(name, counts, failed, flush=True)
    if code != 0 or not summaries:
        print(log[-1800:], flush=True)
    return record


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--inventory", type=Path)
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--report", type=Path, default=HERE / "regression.json")
    args = parser.parse_args()
    tests = inventory(args.inventory)
    serial = sorted(k for k in tests if k.split("/")[0] in SERIAL)
    rows = []
    def save(row):
        rows.append(row)
        args.report.write_text(json.dumps(sorted(rows, key=lambda r:r["target"]), indent=2), encoding="utf8")
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        jobs = [pool.submit(run, (name, tests[name])) for name in sorted(tests) if name not in serial]
        for job in concurrent.futures.as_completed(jobs):
            save(job.result())
    for name in serial:
        save(run((name, tests[name])))
    if len(rows) != len(tests) or any(r["exit"] != 0 or r["passed"] is None for r in rows):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
