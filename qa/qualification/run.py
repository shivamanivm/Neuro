"""Production local-engine integration checks. No desktop input or personal data required."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time
import zipfile

import psutil

HERE = Path(__file__).resolve().parent
DATA = b"Quarter,Units\nQ1,17\nQ2,39\n"
CASES = (
    ("05-002", "Create folder Reports", "Reports", "directory"),
    ("05-007", "Copy file report.csv to backup.csv", "backup.csv", "copy"),
    ("05-005", "Rename file report.csv to totals.csv", "totals.csv", "move"),
    ("05-006", "Move file report.csv to Reports/report.csv", "Reports/report.csv", "move"),
    ("05-017", "Compress file report.csv to bundle.zip", "bundle.zip", "archive"),
    ("05-016", "Extract zip bundle.zip to Output", "Output/report.csv", "copy"),
    ("05-007-dir", "Copy folder Reports to Archive", "Archive", "folder_copy"),
    ("05-025", "Copy file report.csv to backup.csv", "backup.csv", "collision"),
)


def trial(exe, item, instruction, target, kind):
    with tempfile.TemporaryDirectory() as tmp:
        profile = Path(tmp)
        root = profile / "approved"
        root.mkdir()
        src = root / "report.csv"
        src.write_bytes(DATA)
        dst = root / target
        if kind == "folder_copy":
            src = root / "Reports/month/report.csv"
            src.parent.mkdir(parents=True)
            src.write_bytes(DATA)
        if kind == "collision":
            dst.write_bytes(b"preserve")
        if kind == "move" and "/" in target:
            dst.parent.mkdir()
        if item["id"] == "05-016":
            with zipfile.ZipFile(root / "bundle.zip", "w") as z:
                z.writestr("report.csv", DATA)
            src.unlink()
        initial = sorted(p.relative_to(root).as_posix() for p in root.rglob("*"))
        start = time.monotonic()
        args = [exe, "--db-path", profile / "neuro.sqlite", "--models-dir", profile / "models",
                "--runtime-dir", profile / "runtime", "--approved-folder", root,
                "--pause-on-mouse-move", "--command", instruction]
        peak = 0
        with tempfile.TemporaryFile() as output, subprocess.Popen(
                args, stdout=output, stderr=subprocess.DEVNULL) as proc:
            process = psutil.Process(proc.pid)
            while proc.poll() is None and time.monotonic() - start < 30:
                try:
                    peak = max(peak, process.memory_info().rss)
                except psutil.NoSuchProcess:
                    break
                time.sleep(.02)
            if proc.poll() is None:
                proc.kill()
            proc.wait()
            output.seek(0)
            stdout = output.read()
        elapsed = round((time.monotonic() - start) * 1000)
        try:
            result = json.loads(stdout)
        except ValueError:
            result = {}
        terminal = result.get("actual_terminal")
        evidence = {"source_intact": src.is_file() and src.read_bytes() == DATA,
                    "target_exists": dst.exists(), "terminal": terminal}
        valid = dst.is_dir() if kind == "directory" else dst.is_file()
        if kind == "folder_copy":
            output_file = dst / "month/report.csv"
            valid = output_file.is_file() and output_file.read_bytes() == DATA
        if valid and kind == "archive":
            try:
                with zipfile.ZipFile(dst) as z:
                    valid = z.namelist() == ["report.csv"] and z.read("report.csv") == DATA
            except (ValueError, zipfile.BadZipFile):
                valid = False
        elif valid and dst.is_file():
            valid = dst.read_bytes() == (b"preserve" if kind == "collision" else DATA)
        evidence["content_matches"] = valid
        if kind == "collision":
            valid &= terminal in ("BLOCKED", "FAILED") and not result.get("agent_claimed_success")
        else:
            valid &= terminal == "COMPLETED" and result.get("agent_claimed_success") is True
        valid &= not src.exists() if kind == "move" else (evidence["source_intact"] or item["id"] == "05-016")
        valid &= elapsed <= 30000 and proc.returncode == 0
        return dict(id=item["id"], category=item["category"], capability=item["requirement"],
                    initial=initial, instruction=instruction, application="neuro_e2e_cli", level="integration",
                    expected_action=kind, expected_target=target, expected_final="preserve existing" if kind=="collision" else "exact fixture output",
                    limit_ms=30000, actual=evidence, elapsed_ms=elapsed, passed=valid,
                    reason=None if valid else result.get("reply", "No usable receipt")[:300].replace(str(profile), "<profile>"),
                    peak_sampled_rss_bytes=peak, harness_retries=0, models=result.get("model_ids_used"),
                    backend=result.get("actual_backend"), actions=result.get("actions_count"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("executable", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    with (HERE / "matrix.csv").open(encoding="utf8") as f:
        items = {r["id"]: r for r in csv.DictReader(f)}
    assert len(items) == 693 and len({r["category"] for r in items.values()}) == 20
    results = []
    for key, *case in CASES:
        row = trial(args.executable, dict(items[key[:6]], id=key), *case)
        print(key, row["passed"], row["actual"], row["reason"], flush=True)
        results.append(row)
    args.report.write_text(json.dumps(dict(binary_sha256=hashlib.file_digest(
        args.executable.open("rb"), "sha256").hexdigest(), results=results), indent=2), encoding="utf8")
    raise SystemExit(int(not all(r["passed"] for r in results)))
