"""Check the editable compiler fork without overwriting the historical baseline."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil

from benchmark_ruoyi import ROOT, attempt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", choices=["parse", "compile"], default="compile")
    parser.add_argument("--jdk", type=Path, required=True)
    parser.add_argument("--release", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    destination = ROOT / "target/compatibility" / stamp
    destination.mkdir(parents=True)
    # A running Windows executable cannot be overwritten by the next cargo build.
    driver = destination / "driver.exe"
    shutil.copyfile(ROOT / "target/release/javac-comparison-driver.exe", driver)
    prepared = ROOT / "target/ruoyi-input"
    command = [driver, "--sources", prepared / "sources.txt"]
    if args.phase == "parse":
        command.append("--parse")
    else:
        output = destination / "classes"
        output.mkdir()
        command += ["--classpath-file", prepared / "classpath.txt", "--release", str(args.release), "--output-dir", output]
    environment = dict(os.environ, JAVA_HOME=str(args.jdk.resolve()), RUSTY_JAVAC_TRACE="1", RUSTY_JAVAC_DUMP_DIR=str(destination / "diagnostics"))
    result = attempt(command, destination / f"{args.phase}.log", timeout=args.timeout, env=environment)
    result["driver_sha256"] = hashlib.sha256(driver.read_bytes()).hexdigest()
    result["class_files"] = len(list(destination.rglob("*.class")))
    result["phase"] = args.phase
    (destination / "report.json").write_text(json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8")
    print(json.dumps(result, indent=2, ensure_ascii=True), flush=True)
    lines = Path(result["log"]).read_text(encoding="utf-8", errors="replace").splitlines()
    errors = [line for line in lines if "error[" in line or line.startswith("error:") or line.startswith("PARSE_SUMMARY")]
    print("\n".join(errors[:25]).encode("ascii", errors="backslashreplace").decode(), flush=True)
    print("Last progress: " + next((line for line in reversed(lines) if line.startswith("TRACE")), "").encode("ascii", errors="backslashreplace").decode(), flush=True)
    raise SystemExit(0 if result["status"] == "passed" else 1)


if __name__ == "__main__":
    main()
