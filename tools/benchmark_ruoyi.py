"""Run full-project compilation gates before reporting any performance ratio."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
from compare_classfiles import compare
import time

from benchmark_reference import REVISION, measure, reference_git, run

ROOT = Path(__file__).resolve().parents[1]


def attempt(command, logfile, timeout=90, env=None):
    start = time.perf_counter()
    with logfile.open("wb") as stream:
        try:
            result = subprocess.run([str(x) for x in command], stdout=stream,
                                    stderr=subprocess.STDOUT, timeout=timeout, env=env)
            status = "passed" if result.returncode == 0 else "failed"
            code = result.returncode
        except subprocess.TimeoutExpired:
            status, code = "timeout", None
    return {"status": status, "exit_code": code,
            "attempt_ms": (time.perf_counter() - start) * 1000,
            "log": str(logfile), "command": [str(x) for x in command]}


def argfile(path, sources, classpath, output, release, debug_locals=False):
    # javac argument-file quoting; forward slashes avoid Windows escape ambiguity.
    values = ["-encoding", "UTF-8", "-proc:none", *(["-g"] if debug_locals else []), "--release", str(release),
              "-classpath", classpath.replace("\\", "/"), "-d", output.as_posix()]
    values.extend(p.as_posix() for p in sources)
    path.write_text("\n".join('"' + v.replace('"', '\\"') + '"' for v in values) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", required=True, type=Path)
    parser.add_argument("--input", type=Path, default=ROOT / "target/ruoyi-input")
    parser.add_argument("--driver", type=Path, default=ROOT / "target/release/javac-comparison-driver.exe")
    parser.add_argument("--driver-source-archive", type=Path)
    parser.add_argument("--runtime-jdk", type=Path, help="JDK used for class verification and runtime gates")
    parser.add_argument("--debug-locals", action="store_true", help="Enable full local-variable debug tables in both compilers")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--release", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=90)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("runs must be positive")
    jdk, prepared = args.jdk.resolve(), args.input.resolve()
    javac = jdk / "bin/javac.exe"
    driver = args.driver.resolve()
    runtime_jdk = (args.runtime_jdk or jdk).resolve()
    os.environ["JAVA_HOME"] = str(jdk)
    for name in ("RUSTY_JAVAC_TRACE", "RUSTY_JAVAC_DUMP_DIR", "RUSTY_JAVAC_PROFILE"):
        os.environ.pop(name, None)
    inventory = json.loads((prepared / "inventory.json").read_text(encoding="utf-8"))
    sources = [Path(line) for line in (prepared / "sources.txt").read_text(encoding="utf-8").splitlines() if line]
    for item in inventory["sources"]:
        if hashlib.sha256(Path(item["path"]).read_bytes()).hexdigest() != item["sha256"]:
            raise RuntimeError(f"Source snapshot changed: {item['path']}")
    cp = (prepared / "classpath.txt").read_text(encoding="utf-8").strip()
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    destination = ROOT / "target/ruoyi-benchmarks" / stamp
    destination.mkdir(parents=True)
    # Every gate and timing sample must use the same executable, even when a
    # separate development process rebuilds target/release during a benchmark.
    source_driver=driver
    driver=destination / "driver.exe"
    shutil.copy2(source_driver,driver)
    revision = reference_git("rev-parse", "HEAD")
    if revision != REVISION or reference_git("status", "--porcelain"):
        raise RuntimeError("Reference checkout must match the clean pinned revision")
    report = {"utc": stamp, "upstream_revision": revision,
              "platform": platform.platform(), "cpu": platform.processor(),
              "logical_cpus": os.cpu_count(),
              "driver_sha256": hashlib.sha256(driver.read_bytes()).hexdigest(),
              "driver_source": str(source_driver), "driver_snapshot": str(driver),
              "debug_locals": args.debug_locals, "runtime_jdk": str(runtime_jdk),
              "driver_source_archive": str(args.driver_source_archive) if args.driver_source_archive else None,
              "driver_source_archive_sha256": hashlib.sha256(args.driver_source_archive.read_bytes()).hexdigest() if args.driver_source_archive else None,
              "jdk_release": (jdk / "release").read_text(encoding="utf-8"),
              "inventory": {k: v for k, v in inventory.items() if k != "sources"},
              "classpath_jars": len(cp.split(";")), "runs": args.runs, "release": args.release,
              "method": f"All six modules' main Java sources in one compiler invocation, shared union of Maven compile dependencies; no Maven/download/resource/test/package time; no incremental builds. Each sample uses a new compiler process and output directory, with warm filesystem caches. Both javac and rusty-javac target Java {args.release} bytecode. Windows peak working set includes JVM startup.",
              "gates": {}, "timings": {}, "speedup": None}
    report["method"] += " Debug-local tables are " + ("enabled in both compilers." if args.debug_locals else "disabled in both compilers; normal source/line tables remain.")
    # Preserve partial evidence even when a gate fails or times out.
    def save():
        (destination / "report.json").write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
    parse_command = [driver, "--parse", "--sources", prepared / "sources.txt"]
    report["gates"]["parse"] = attempt(parse_command, destination / "parse.log", timeout=30)
    save()
    print(f"Parse gate: {report['gates']['parse']['status']}", flush=True)
    commands = {}
    for compiler in ("javac", "rusty-javac"):
        output = destination / compiler / "gate"
        output.mkdir(parents=True)
        if compiler == "javac":
            arguments = destination / "gate-javac.args"
            argfile(arguments, sources, cp, output, release=args.release, debug_locals=args.debug_locals)
            command = [javac, "@" + str(arguments)]
        else:
            command = [driver, "--sources", prepared / "sources.txt", "--classpath-file",
                       prepared / "classpath.txt", "--release", str(args.release), *(["--debug-locals"] if args.debug_locals else []), "--output-dir", output]
        commands[compiler] = command
        gate = attempt(command, destination / f"{compiler}-gate.log", timeout=args.timeout)
        gate["class_files"] = len(list(output.rglob("*.class")))
        report["gates"][compiler] = gate
        save()
        print(f"{compiler} compile gate: {gate['status']}, {gate['class_files']} class files", flush=True)
    # Verification and observed behavior are mandatory before timing claims.
    if all(report["gates"][name]["status"] == "passed" for name in commands):
        reference = destination / "javac/gate"
        actual = destination / "rusty-javac/gate"
        metadata = compare(reference, actual)
        (destination / "metadata-differences.json").write_text(json.dumps(metadata, indent=2, ensure_ascii=False), encoding="utf-8")
        report["metadata"] = {key: value for key, value in metadata.items() if key != "differences"}
        verification = {}
        for name in commands:
            verification[name] = attempt([sys.executable, ROOT / "tools/verify_ruoyi.py", "--jdk", runtime_jdk, "--classes", destination / name / "gate"], destination / (name + "-verification.log"), timeout=args.timeout)
            print(f"{name} verifier gate: {verification[name]['status']}", flush=True)
        report["gates"]["verification"] = verification
        smoke = attempt([sys.executable, ROOT / "tools/check_ruoyi_runtime.py", "--jdk", runtime_jdk, "--reference", reference, "--classes", actual], destination / "runtime-smoke.log", timeout=args.timeout)
        report["gates"]["runtime_smoke"] = smoke
        print(f"Runtime comparison gate: {smoke['status']}", flush=True)
        save()
        if not (all(gate["status"] == "passed" for gate in verification.values())
                and smoke["status"] == "passed" and not metadata["missing_classes"] and not metadata["extra_classes"]):
            report["comparison_note"] = "Performance comparison withheld: verification, runtime comparison or class inventory gate failed."
            save()
            print(f"Report: {destination / 'report.json'}", flush=True)
            return
    # A failed compiler is never included in performance comparisons.
    successful = [k for k in commands if report["gates"][k]["status"] == "passed"]
    for compiler in successful:
        report["timings"][compiler] = {"samples": []}
    for iteration in range(args.runs):
        order = successful if iteration % 2 == 0 else list(reversed(successful))
        for compiler in order:
            output = destination / compiler / f"run-{iteration}"
            output.mkdir(parents=True)
            if compiler == "javac":
                arguments = destination / f"run-{iteration}-javac.args"
                argfile(arguments, sources, cp, output, release=args.release, debug_locals=args.debug_locals)
                command = [javac, "@" + str(arguments)]
            else:
                command = list(commands[compiler])
                command[-1] = output
            sample = measure(command)
            sample["class_files"] = len(list(output.rglob("*.class")))
            if sample["class_files"] != report["gates"][compiler]["class_files"]:
                raise RuntimeError(f"Output class count changed: {compiler}")
            report["timings"][compiler]["samples"].append(sample)
            print(f"{compiler} run {iteration + 1}: {sample['elapsed_ms']:.1f} ms", flush=True)
            save()
    for compiler, values in report["timings"].items():
        values["median_ms"] = statistics.median(s["elapsed_ms"] for s in values["samples"])
        peaks = [s["peak_working_set_mib"] for s in values["samples"] if s["peak_working_set_mib"] is not None]
        values["median_peak_working_set_mib"] = statistics.median(peaks) if peaks else None
    if len(successful) == 2:
        javac_median = report["timings"]["javac"]["median_ms"]
        rust_median = report["timings"]["rusty-javac"]["median_ms"]
        report["speedup"] = round(javac_median / rust_median, 3) if rust_median > 0 else None
        report["comparison_note"] = f"Both compilers targeted Java {args.release} bytecode and passed compilation, JVM verification, class inventory and RuoYi metadata/pure-utility runtime comparison gates. These gates do not prove complete Java language compatibility."
    else:
        report["comparison_note"] = "Full-project performance ratio unavailable: at least one compiler did not successfully compile the input. Failure/timeout latency is not compilation performance."
    if hashlib.sha256(driver.read_bytes()).hexdigest() != report["driver_sha256"]:
        raise RuntimeError("Frozen driver changed during benchmark")
    save()
    print(f"Report: {destination / 'report.json'}", flush=True)


if __name__ == "__main__":
    main()
