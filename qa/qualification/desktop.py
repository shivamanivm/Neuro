"""Run typed commands through an isolated NeuroNest Windows UI and collect independent evidence."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
CASES = {
    "folder": ("05-007", "Copy folder Reports to Archive"),
    "zip": ("05-017", "Compress file report.csv to bundle.zip"),
    "copy": ("05-007", "Copy file report.csv to backup.csv"),
    "extract": ("05-016", "Extract zip bundle.zip to Output"),
    "rename": ("05-005", "Rename file report.csv to backup.csv"),
    "move": ("05-006", "Move file report.csv to Reports/report.csv"),
    "create": ("05-002", "Create folder Reports"),
    "rename-folder": ("05-005", "Rename folder Reports to Archive"),
    "move-folder": ("05-006", "Move folder Reports to Archive/Reports"),
    "zip-folder": ("05-017", "Compress folder Reports to bundle.zip"),
    "none": ("04-031", "What is the battery percentage?"),
}


def collect(folder, exe):
    with (HERE / "matrix.csv").open(encoding="utf8") as src:
        items = {r["id"]: r for r in csv.DictReader(src)}
    with exe.open("rb") as src:
        digest = hashlib.file_digest(src, "sha256").hexdigest()
    expected = hashlib.sha256(b"Quarter,Units\nQ1,17\nQ2,39\n").hexdigest()
    results = []
    for fixture, (key, prompt) in CASES.items():
        file = folder / (fixture + ".json")
        record = json.loads(file.read_text(encoding="utf-8-sig")) if file.exists() else {}
        match = (record.get("executable_sha256", "").lower() == digest
                 and record.get("prompt") == prompt and record.get("fixture") == fixture
                 and record.get("duration_ms", 90001) <= 90000
                 and record.get("result", "").startswith("completed|verified"))
        proof = record.get("independent_evidence")
        if fixture == "create":
            match &= proof == "Created directory exists"
        elif fixture != "none":
            match &= (proof or "").lower() == expected
        else:
            match &= "Battery:" in record.get("result", "")
        results.append(dict(id=f"UI-{fixture}", requirement=key, category=items[key]["category"],
                            capability=items[key]["requirement"], initial="Clean isolated profile, "+fixture,
                            instruction=prompt, application="NeuroNest Assistant", path="Windows UIA -> Tauri -> native",
                            model="No models provisioned", expected_action="Set command, invoke Send, verify result",
                            expected_final="Battery receipt" if fixture=="none" else "Exact fixture outcome, original source state checked",
                            timeout_ms=90000, elapsed_ms=record.get("duration_ms"), passed=match,
                            desktop_verified=match and fixture!="none", actual=record.get("result"),
                            evidence=proof, peak_app_working_set_bytes=record.get("peak_working_set_bytes"),
                            retries=0, failure_reason=None if match else "Missing or inconsistent UI observation"))
    (HERE / "desktop.json").write_text(json.dumps(dict(executable_sha256=digest, results=results), indent=2), encoding="utf8")
    return all(r["passed"] for r in results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", type=Path, default=ROOT / "target/debug/neuronest.exe")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        folder = Path(tmp)
        for case in CASES:
            subprocess.run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                            ROOT / "scripts/skydive-typed-task-smoke.ps1", "-Executable", args.exe,
                            "-Report", folder / (case+".json"), "-FileFixture", case], check=False)
        raise SystemExit(int(not collect(folder, args.exe)))
