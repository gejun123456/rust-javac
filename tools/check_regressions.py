"""Run compiler regressions from an immutable source snapshot.

Default: every local native test, tool contracts, and mandatory upstream cases.
--full also executes the whole adapted upstream inventory. Unsupported and
outcome-only cases are reported separately and never count as full javac passes.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
BAD_STATUSES = {"failed", "crashed", "timeout", "adapter_error", "reference_timeout", "reference_incompatible", "not_run"}


def upstream_issues(report, baseline, required=None):
    actual = {case["id"]: case["status"] for case in report["cases"]}
    issues = [f"{case}: {status}" for case, status in actual.items()
              if status in BAD_STATUSES or status not in {"passed", "outcome_only", "unsupported"}]
    if len(actual) != len(report["cases"]):
        issues.append("duplicate testcase IDs")
    if required is not None:
        issues += [f"{case}: required pass, got {actual.get(case, 'missing')}"
                   for case in sorted(required) if actual.get(case) != "passed"]
    for previous, allowed in [("passed", {"passed"}), ("outcome_only", {"passed", "outcome_only"})]:
        issues += [f"{case}: {previous} regressed to {actual.get(case, 'missing')}"
                   for case in baseline.get(previous, []) if actual.get(case) not in allowed]
    if "inventory" in baseline and set(actual) != set(baseline["inventory"]):
        issues.append("upstream inventory differs from the complete pinned testcase set")
    return issues


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def native_ok(item):
    return (item["exit_code"] == 0 and item["summaries"] > 0 and item["failed"] == 0
            and item["ignored"] == 0 and item["filtered"] == 0 and item["unchanged"])


def jdk_probe(home, expected):
    probes = []
    for name, pattern in [("java", r'\bversion\s+"([^"]+)"'), ("javac", r'\bjavac\s+(\S+)')]:
        binary = home.resolve() / "bin" / (name + ".exe")
        if not binary.is_file():
            raise ValueError("JDK executable missing: " + str(binary))
        result = subprocess.run([binary, "-version"], capture_output=True, timeout=30)
        output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
        version = re.search(pattern, output)
        if result.returncode or not version or not version[1].startswith(expected + "."):
            raise ValueError("Actual " + name + " must be JDK " + expected + ": " + output)
        probes.append({"command": [str(binary), "-version"], "output": output,
                       "exit_code": result.returncode, "binary_sha256": digest(binary)})
    return {"home": str(home.resolve()), "release_sha256": digest(home / "release"), "probes": probes}


def upstream_inputs(lock):
    checkout = ROOT / lock["destination"]
    command = ["git", "-c", "safe.directory=" + checkout.as_posix(), "-C", str(checkout)]
    revision = subprocess.check_output(command + ["rev-parse", "HEAD"], text=True).strip()
    if revision != lock["commit"] or subprocess.check_output(command + ["status", "--porcelain"], text=True).strip():
        raise ValueError("Upstream must match its locked commit and remain clean")
    files = {}
    for directory in lock["sparse_paths"]:
        for parent, directories, names in os.walk(checkout / directory):
            directories[:] = [name for name in directories if name != ".git"]
            for name in names:
                path = Path(parent) / name
                files[path.relative_to(checkout).as_posix()] = digest(path)
    return {"commit": revision, "files": dict(sorted(files.items()))}


def snapshot(destination):
    files = {}
    for directory in ["src", "crates", "tests", "tools", "fixtures", ".cargo"]:
        for parent, directories, names in os.walk(ROOT / directory):
            directories[:] = [name for name in directories if name not in {"target", ".cache", "__pycache__", ".git"}]
            for name in names:
                path = Path(parent) / name
                files[path.relative_to(ROOT).as_posix()] = path.read_bytes()
    for name in ["Cargo.toml", "Cargo.lock"]:
        files[name] = (ROOT / name).read_bytes()
    for name, contents in files.items():
        path = destination / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(contents)
    return {name: hashlib.sha256(data).hexdigest() for name, data in sorted(files.items())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", type=Path, default=os.environ.get("JAVA_HOME"))
    parser.add_argument("--java8", type=Path, default=os.environ.get("JAVA8_HOME"))
    parser.add_argument("--cargo", default=shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo.exe"))
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--full", action="store_true", help="run every adapted upstream testcase, with no baseline status downgrades")
    parser.add_argument("--native-target", action="append", default=[], help="optional focused local target; default runs ALL native tests")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--timeout", type=float, default=600, help="timeout per native test executable")
    parser.add_argument("--asmtools", type=Path)
    parser.add_argument("--testng", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--build-dir", type=Path, default=ROOT / "target/regression-build",
                        help="Cargo artifacts directory; may be on another drive")
    args = parser.parse_args()
    if not 1 <= args.jobs <= 8 or args.timeout <= 0:
        parser.error("invalid jobs or timeout")
    for name, home, version in [("--jdk / JAVA_HOME", args.jdk, "21"), ("--java8 / JAVA8_HOME", args.java8, "1.8")]:
        if home is None or not (home / "release").is_file():
            parser.error(name + " must identify an installed JDK; missing Java checks cannot count as passes")
        match = re.search(r'JAVA_VERSION="([^"]+)"', (home / "release").read_text(encoding="utf-8"))
        if not match or not match[1].startswith(version + "."):
            parser.error(name + " must be JDK " + version)
    jdks = [jdk_probe(args.jdk, "21"), jdk_probe(args.java8, "1.8")]
    from fetch_testng import default_destination, framework_metadata
    from fetch_asmtools import default_destination as assembler_destination, jar_metadata
    framework = framework_metadata(args.testng or default_destination())
    assembler = args.asmtools or assembler_destination() / "asmtools.jar"
    if args.full:
        jar_metadata(assembler)
    policy = json.loads((ROOT / "fixtures/openjdk/regressions.json").read_text(encoding="utf-8"))
    lock = json.loads((ROOT / "fixtures/openjdk/upstream.json").read_text(encoding="utf-8"))
    baseline = json.loads((ROOT / "fixtures/openjdk/regression-baseline.json").read_text(encoding="utf-8"))
    if policy["upstream_commit"] != lock["commit"] or baseline["upstream_commit"] != lock["commit"]:
        parser.error("regression policies must match the locked upstream revision")
    suite = ROOT / lock["destination"] / lock["suite"]
    if not suite.is_dir():
        parser.error("pinned upstream sources missing; run python tools/fetch_openjdk_tests.py")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    output = (args.output or ROOT / "target/regressions" / stamp).resolve()
    output.mkdir(parents=True, exist_ok=False)
    print("Report:", str(output).encode("ascii", errors="backslashreplace").decode(), flush=True)
    build = args.build_dir.resolve()
    build.parent.mkdir(parents=True, exist_ok=True)
    build_lock = build.parent / (build.name + ".lock")
    try:
        with build_lock.open("x", encoding="utf-8") as handle:
            json.dump({"pid": os.getpid(), "output": str(output)}, handle)
    except FileExistsError:
        parser.error("another regression run owns " + str(build_lock) + "; preserve its running binaries")
    report = {"mode": "full" if args.full else "mandatory", "status": "in_progress", "stages": [],
              "full_native_suite": not args.native_target, "all_javac_cases_passed": False, "jdks": jdks,
              "build_directory": str(build)}

    def save():
        temporary = output / "report.json.tmp"
        temporary.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        os.replace(temporary, output / "report.json")

    def run(name, command, cwd, env, timeout=None):
        with (output / (name + ".stdout")).open("wb") as stdout, (output / (name + ".stderr")).open("wb") as stderr:
            result = subprocess.run(list(map(str, command)), cwd=cwd, env=env, stdout=stdout, stderr=stderr, timeout=timeout)
        row = {"name": name, "command": list(map(str, command)), "exit_code": result.returncode}
        report["stages"].append(row)
        save()
        print(name, result.returncode, flush=True)
        return row

    try:
        source = output / "source"
        files = snapshot(source)
        (output / "sources.json").write_text(json.dumps(files, indent=2), encoding="utf-8")
        report["source_manifest_sha256"] = digest(output / "sources.json")
        policy = json.loads((source / "fixtures/openjdk/regressions.json").read_text(encoding="utf-8"))
        baseline = json.loads((source / "fixtures/openjdk/regression-baseline.json").read_text(encoding="utf-8"))
        lock = json.loads((source / "fixtures/openjdk/upstream.json").read_text(encoding="utf-8"))
        if policy["upstream_commit"] != lock["commit"] or baseline["upstream_commit"] != lock["commit"]:
            raise ValueError("Snapshot regression policies do not match upstream lock")
        upstream_before = upstream_inputs(lock)
        (output / "upstream-inputs.json").write_text(json.dumps(upstream_before, indent=2), encoding="utf-8")
        report["upstream_manifest_sha256"] = digest(output / "upstream-inputs.json")
        # Tool contracts use their own ROOT; copy only the byte-locked framework.
        copied_framework = source / ".cache/testng" / framework["version"]
        copied_framework.mkdir(parents=True)
        for artifact in framework["artifacts"]:
            shutil.copy2(artifact["path"], copied_framework / artifact["file"])
        report["testng"] = framework_metadata(copied_framework)
        env = os.environ.copy()
        env.update(JAVA_HOME=str(args.jdk.resolve()), JAVA8_HOME=str(args.java8.resolve()),
                   PATH=str(args.jdk.resolve() / "bin") + os.pathsep + env.get("PATH", ""), PYTHONUTF8="1")
        env.pop("RUST_MIN_STACK", None)
        for key in list(env):
            if key.startswith("RUSTY_JAVAC_"):
                env.pop(key)
        if "CARGO_HOME" not in env and (ROOT / ".cache/cargo").is_dir():
            env["CARGO_HOME"] = str(ROOT / ".cache/cargo")
        command = [args.cargo, "test", "--locked", "--no-run", "--message-format=json", "--target-dir", build]
        if not args.native_target:
            command += ["--workspace", "--tests"]
        if args.offline:
            command.append("--offline")
        for target in args.native_target:
            command += ["--test", target]
        if run("build", command, source, env)["exit_code"]:
            raise RuntimeError("native test build failed")
        executables = {}
        for line in (output / "build.stdout").read_text(encoding="utf-8").splitlines():
            artifact = json.loads(line)
            if artifact.get("reason") == "compiler-artifact" and artifact.get("profile", {}).get("test") and artifact.get("executable"):
                path = Path(artifact["executable"])
                manifest = Path(artifact.get("manifest_path", source / "Cargo.toml"))
                executables[str(path)] = {"name": artifact["target"]["name"], "path": str(path),
                                          "cwd": str(manifest.parent), "sha256": digest(path)}
        if not executables:
            raise RuntimeError("build returned no test executables")
        driver = build / "debug/javac-comparison-driver.exe"
        report["driver_sha256"] = digest(driver)
        def native(item):
            path = Path(item["path"])
            unique = hashlib.sha256(str(path).encode("utf-8")).hexdigest()[:12]
            log = output / ("native-" + item["name"] + "-" + unique + ".log")
            try:
                with log.open("wb") as stream:
                    result = subprocess.run([path, "--test-threads=2"], cwd=item["cwd"], env=env, stdout=stream, stderr=subprocess.STDOUT, timeout=args.timeout)
                code = result.returncode
            except subprocess.TimeoutExpired:
                code = "timeout"
            summaries = re.findall(rb"test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; \d+ measured; (\d+) filtered out;", log.read_bytes())
            return dict(item, exit_code=code, passed=sum(int(x[0]) for x in summaries), failed=sum(int(x[1]) for x in summaries),
                        ignored=sum(int(x[2]) for x in summaries), filtered=sum(int(x[3]) for x in summaries),
                        summaries=len(summaries), unchanged=digest(path) == item["sha256"],
                        log=str(log.relative_to(output)), log_sha256=digest(log))
        report["native"] = []
        report["native_expected_executables"] = len(executables)
        with ThreadPoolExecutor(max_workers=args.jobs) as workers:
            for future in as_completed([workers.submit(native, item) for item in executables.values()]):
                item = future.result()
                report["native"].append(item)
                save()
                print("native", item["name"], item["exit_code"], "passed", item["passed"], "failed", item["failed"], flush=True)
        report["native_passed"] = all(native_ok(item) for item in report["native"])
        if not args.native_target:
            completed = {item["name"]: item["passed"] for item in report["native"]}
            report["missing_native_regressions"] = [name for name, minimum in policy["native_minimum_tests"].items()
                                                     if completed.get(name, 0) < minimum]
            report["native_passed"] &= not report["missing_native_regressions"]
        if digest(driver) != report["driver_sha256"]:
            raise RuntimeError("native tests' driver changed while tests were running")
        tools = run("tools", [sys.executable, "-m", "unittest", "discover", "-s", "tools", "-p", "test_*.py"], source, env)
        family = json.loads((source / "fixtures/openjdk/testng-runtime-family.json").read_text(encoding="utf-8"))
        required = set(policy["cases"]) | set(family["cases"])
        selected = output / "required-cases.txt"
        selected.write_text("\n".join(sorted(required)) + "\n", encoding="utf-8")
        upstream_command = [sys.executable, source / "tools/run_openjdk_tests.py", "--suite", suite, "--jdk", args.jdk.resolve(),
                            "--driver", driver, "--testng", copied_framework, "--asmtools", assembler,
                            "--jobs", str(args.jobs), "--timeout", "60", "--max-tests", "0", "--output", output / "upstream"]
        if not args.full:
            upstream_command += ["--case-list", selected]
        stage = run("upstream", upstream_command, source, env)
        raw = json.loads((output / "upstream/report.json").read_text(encoding="utf-8"))
        report["upstream_counts"] = raw["counts"]
        report["upstream_issues"] = upstream_issues(raw, baseline if args.full else {}, required)
        report["snapshot_unchanged"] = all(digest(source / name) == sha for name, sha in files.items())
        report["upstream_inputs_unchanged"] = upstream_inputs(lock) == upstream_before
        report["driver_unchanged"] = digest(driver) == report["driver_sha256"] == raw["driver_sha256"]
        report["native_binaries_unchanged"] = all(digest(item["path"]) == item["sha256"] for item in report["native"])
        report["jdk_inputs_unchanged"] = all(digest(Path(item["home"]) / "release") == item["release_sha256"]
            and all(digest(probe["command"][0]) == probe["binary_sha256"] for probe in item["probes"]) for item in jdks)
        passed = report["native_passed"] and tools["exit_code"] == 0 and stage["exit_code"] == 0 and not report["upstream_issues"]
        passed = passed and all(report[key] for key in ["snapshot_unchanged", "upstream_inputs_unchanged", "driver_unchanged", "native_binaries_unchanged", "jdk_inputs_unchanged"])
        report["status"] = "passed" if passed else "failed"
        report["all_javac_cases_passed"] = bool(passed and args.full and not args.native_target and set(raw["counts"]) == {"passed"})
        save()
        print(json.dumps({key: report[key] for key in ["status", "upstream_counts", "all_javac_cases_passed"]}), flush=True)
        print("Report:", str(output).encode("ascii", errors="backslashreplace").decode(), flush=True)
        return 0 if passed else 1
    except Exception as error:
        report.update(status="failed", error=str(error))
        save()
        raise
    finally:
        build_lock.unlink()


if __name__ == "__main__":
    sys.exit(main())
