"""Benchmark complete prepared OSS modules with both compiler servers warmed.

Inventory JSON contains projects with name, sources, classpath, release,
parameters, source_sha256 and optional resource_roots, revision, smoke_java.
No downloads or builds run inside measurement. Every request recompiles all
explicit sources plus an edited probe into a newly emptied output directory.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import time
import zipfile

from benchmark_single_file_workers import constant, digest, stats
from compare_classfile_code import compare_code

ROOT = Path(__file__).resolve().parents[1]
ARMS = ("rust_worker", "javac_worker")


def quote(value):
    return '"' + str(value).replace('\\', '\\\\').replace('"', '\\"') + '"'


def runtime_command(command, stem):
    """Use a pathing JAR for runtime CPs; Java @files use the Windows ANSI CP.

    Absolute percent-encoded file URLs preserve Unicode and long classpaths.
    The launcher receives a short Unicode command line rather than a UTF-8
    argument file. Class order and each actual class's CodeSource are retained.
    """
    command = list(map(str, command))
    index = command.index("-cp") + 1
    entries = []
    for item in command[index].split(os.pathsep):
        path = Path(item).resolve()
        entries.append(path.as_uri() + ("/" if path.is_dir() else ""))
    value = "Class-Path: " + " ".join(entries)
    lines = []
    while value:
        lines.append(value[:70]); value = " " + value[70:] if len(value) > 70 else ""
    manifest = "Manifest-Version: 1.0\r\n" + "\r\n".join(lines) + "\r\n\r\n"
    pathing = Path(stem).with_suffix(".classpath.jar")
    with zipfile.ZipFile(pathing, "w") as jar:
        jar.writestr("META-INF/MANIFEST.MF", manifest.encode("ascii"))
    command[index] = str(pathing)
    return command


def inventory(folder):
    return {p.relative_to(folder).as_posix(): p for p in folder.rglob("*.class")}


def shape(path):
    """Only the shape needed to recognize optional synthetic layout helpers."""
    data = path.read_bytes()
    pool, pos, index = [None] * int.from_bytes(data[8:10], "big"), 10, 1
    while index < len(pool):
        tag = data[pos]; pos += 1
        if tag == 1:
            size = int.from_bytes(data[pos:pos + 2], "big"); pos += 2
            pool[index] = data[pos:pos + size].replace(b"\xc0\x80", b"\0").decode("utf-8", "surrogatepass"); pos += size
        elif tag in (7, 8, 16, 19, 20):
            pool[index] = (tag, int.from_bytes(data[pos:pos + 2], "big")); pos += 2
        elif tag in (3, 4, 9, 10, 11, 12, 17, 18): pos += 4
        elif tag in (5, 6): pos += 8; index += 1
        elif tag == 15: pos += 3
        else: raise ValueError(f"Invalid class constant tag {tag}")
        index += 1
    flags, _, _, interfaces = struct.unpack_from(">HHHH", data, pos); pos += 8 + interfaces * 2

    def members():
        nonlocal pos
        count = int.from_bytes(data[pos:pos + 2], "big"); pos += 2
        result = []
        for _ in range(count):
            access, name, desc, attrs = struct.unpack_from(">HHHH", data, pos); pos += 8
            result.append((access, pool[name], pool[desc]))
            for _ in range(attrs):
                length = int.from_bytes(data[pos + 2:pos + 6], "big"); pos += 6 + length
        return result
    fields, methods = members(), members()
    references = {pool[v[1]] + ".class" for v in pool if isinstance(v, tuple) and v[0] == 7}
    return flags, fields, methods, references


def compare_inventory(native, rust):
    n, r = inventory(native), inventory(rust)
    refs = set()
    for path in r.values(): refs.update(shape(path)[3])
    allowed, missing = [], []
    for name in sorted(n.keys() - r.keys()):
        flags, fields, methods, _ = shape(n[name])
        empty = not fields and not methods
        enum = bool(fields) and all(f & 0x1000 and f & 8 and v.startswith("$SwitchMap$") and d == "[I" for f, v, d in fields)
        enum &= all(v == "<clinit>" for _, v, _ in methods)
        (allowed if flags & 0x1000 and (empty or enum) and name not in refs else missing).append(name)
    return dict(native_classes=len(n), rust_classes=len(r), missing_required_classes=missing,
                allowed_unreferenced_synthetic_helpers=allowed, extra_rust_classes=sorted(r.keys() - n.keys()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inventory", required=True, type=Path)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--baseline-rust", type=Path,
                        help="also compare an earlier Rust server through the same current client")
    parser.add_argument("--rust-only", action="store_true",
                        help="compare two Rust servers without timing a javac server; requires --baseline-rust")
    parser.add_argument("--jdk", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--include", action="append")
    parser.add_argument("--warmups", type=int, default=40)
    parser.add_argument("--rounds", type=int, default=21)
    args = parser.parse_args()
    if args.rust_only and not args.baseline_rust:
        parser.error("--rust-only requires --baseline-rust")
    if args.warmups < 1 or args.rounds < 3 or args.warmups + args.rounds >= 255:
        parser.error("Need >=1 warmup, >=3 samples and <255 requests per server")
    base = args.output.resolve(); base.mkdir(parents=True, exist_ok=False)
    args.rust = args.rust.resolve(); args.jdk = args.jdk.resolve()
    arms = ARMS
    if args.baseline_rust:
        args.baseline_rust = args.baseline_rust.resolve()
        arms += ("rust_baseline_worker",)
    if args.rust_only:
        arms = ("rust_worker", "rust_baseline_worker")
    reference_arm = "rust_baseline_worker" if args.rust_only else "javac_worker"
    projects = json.loads(args.inventory.read_text(encoding="utf-8"))["projects"]
    if args.include:
        assert set(args.include) <= {p["name"] for p in projects}, "Unknown project"
        projects = [p for p in projects if p["name"] in args.include]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("RUST_JAVAC_", "RUSTY_JAVAC_")) and k != "RUST_MIN_STACK"}
    env["JAVA_HOME"] = str(args.jdk)
    suffix = ".exe" if os.name == "nt" else ""
    java, javac = [str(args.jdk / "bin" / (v + suffix)) for v in ("java", "javac")]
    helpers = base / "helpers"
    result = subprocess.run([javac, "--release", "17", "-proc:none", "-d", str(helpers),
        str(ROOT / "tools/benchmark_workers/JavacWorker.java"), str(ROOT / "tools/benchmark_workers/OssWorkerVerifier.java")], env=env, capture_output=True)
    assert result.returncode == 0, result.stderr
    (helpers / "empty").mkdir()
    pinned = {}
    cp_names = {}

    def pin(path):
        path = Path(path)
        assert path.exists(), f"Missing input: {path}"
        if path.is_file():
            if str(path) not in pinned: pinned[str(path)] = digest(path)
        else:
            for item in path.rglob("*"):
                if item.is_file() and str(item) not in pinned: pinned[str(item)] = digest(item)

    for project in projects:
        assert all(digest(path) == value for path, value in project["source_sha256"].items()), f"Source changed: {project['name']}"
        for path in project["sources"] + project["classpath"] + project.get("resource_roots", []): pin(path)
        for entry in project["classpath"]:
            if entry in cp_names: continue
            path = Path(entry)
            if path.is_dir(): names = set(inventory(path))
            else:
                with zipfile.ZipFile(path) as archive:
                    names = {re.sub(r"^META-INF/versions/[0-9]+/", "", n) for n in archive.namelist() if n.endswith(".class")}
            cp_names[entry] = names
    (base / "pinned-inputs.json").write_text(json.dumps(pinned, indent=2), encoding="utf-8")
    report = dict(status="in_progress", compiler_sha256=digest(args.rust),
        jdk_release=(args.jdk / "release").read_text(), warmups=args.warmups, measured_rounds=args.rounds,
        protocol="Both resident compilers use the same native Rust CLI client and @argfile. New compiler task/context per request. javac reuses StandardJavaFileManager. Per-project fresh servers; -Xms256m -Xmx2048m for javac. Alternating request order. All original module sources plus one edited isolated probe, no implicit compilation or annotation processing. Outputs emptied before each timed request; all class headers and probe ConstantValue checked after every request. No Maven/Gradle, verification, output deletion, hashing or unit tests inside timing. Every timed sample retained.",
        projects={}, rows=[], pinned_files=len(pinned))
    tool_paths = [Path(__file__).resolve(), ROOT / "tools/benchmark_single_file_workers.py",
                  ROOT / "tools/compare_classfile_code.py", ROOT / "tools/compare_classfiles.py",
                  ROOT / "tools/benchmark_workers/JavacWorker.java", ROOT / "tools/benchmark_workers/OssWorkerVerifier.java"]
    tool_paths += [Path(p["smoke_java"]) for p in projects if p.get("smoke_java")]
    report["tool_sha256"] = {p.relative_to(ROOT).as_posix(): digest(p) for p in tool_paths}
    if args.baseline_rust:
        report["baseline_compiler_sha256"] = digest(args.baseline_rust)
        report["protocol"] += " An earlier Rust server uses the same current native CLI and rotating order. Final Rust output manifests are compared; byte differences require matching symbolic constant pools, metadata, instructions, handlers and debug information. CP/method order is normalized; stack maps are independently checked by the JVM verifier."
    if args.rust_only:
        report["protocol"] = "Two resident Rust compilers through the same current CLI, alternating order, empty outputs per request, edited probe, unchanged explicit OSS module sources and dependencies. JVM origin/function checks and normalized code comparison against the pinned baseline; no javac compiler timing, build tools or unit tests."
    report["timing_arms"] = list(arms)

    def save():
        (base / "report.json").write_text(json.dumps(report, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")

    def execute(command, stem, timeout=180):
        if Path(command[0]).stem.lower() == "java":
            actual = runtime_command(command, stem)
        else:
            argfile = stem.with_suffix(".args")
            argfile.write_text("\n".join(quote(v) for v in command[1:]) + "\n", encoding="utf-8")
            actual = [command[0], "@" + str(argfile)]
        result = subprocess.run(actual, env=env, capture_output=True, timeout=timeout)
        stem.with_suffix(".stdout").write_bytes(result.stdout)
        stem.with_suffix(".stderr").write_bytes(result.stderr)
        assert result.returncode == 0, f"{stem.name} failed; see {stem}.stderr"
        return result.stdout.decode("utf-8", "replace")

    save()
    for project in projects:
        name = project["name"]
        assert re.fullmatch(r"[A-Za-z0-9_-]+", name)
        folder = base / name; folder.mkdir()
        out = {arm: folder / arm for arm in arms}
        row = report["projects"][name] = dict(status="in_progress", source_count=len(project["sources"]),
            explicit_input_count=len(project["sources"]) + 1, release=project["release"], parameters=project["parameters"],
            revision=project.get("revision"), classpath_entries=len(project["classpath"]), validation={})
        row["source_content_sha256"] = hashlib.sha256("\n".join(sorted(digest(p) for p in project["sources"])).encode()).hexdigest()
        row["classpath_archive_sha256"] = sorted(digest(p) for p in project["classpath"] if Path(p).is_file())
        servers, endpoints, logs = {}, {}, []
        try:
            commands = [("rust_worker", [str(args.rust), "--worker"])]
            if not args.rust_only:
                commands.append(("javac_worker", [java, "-Xms256m", "-Xmx2048m", "-cp", str(helpers), "JavacWorker"]))
            if args.baseline_rust:
                commands.append(("rust_baseline_worker", [str(args.baseline_rust), "--worker"]))
            for arm, command in commands:
                log = (folder / (arm + ".stderr")).open("wb"); logs.append(log)
                proc = subprocess.Popen(command, cwd=folder, env=env, stdout=subprocess.PIPE, stderr=log, text=True)
                servers[arm] = proc
                ready = proc.stdout.readline().strip()
                assert ready.startswith("RUST_JAVAC_WORKER="), f"{arm} failed to start"
                endpoints[arm] = ready.split("=", 1)[1]
            probe = folder / "OssBenchmarkProbe.java"
            for measured, count in [(False, args.warmups), (True, args.rounds)]:
                for number in range(count):
                    value = (2000000 if measured else 1000000) + number
                    probe.write_text("public final class OssBenchmarkProbe { private static final int BUILD_BENCHMARK_MARKER=" + str(value) + "; public static int marker(){return BUILD_BENCHMARK_MARKER;} }\n", encoding="utf-8")
                    shift = number % len(arms)
                    order = arms[shift:] + arms[:shift]
                    for arm in order:
                        output = out[arm].resolve()
                        assert output.is_relative_to(base) and output.parent == folder.resolve(), "Unsafe output cleanup"
                        if output.exists(): shutil.rmtree(output)
                        output.mkdir()
                        flags = ["--release", str(project["release"]), "-proc:none", "-implicit:none", "-sourcepath", "", "-encoding", "UTF-8", "-g:source,lines"]
                        if project["parameters"]: flags.append("-parameters")
                        flags += ["-cp", os.pathsep.join(project["classpath"]) if project["classpath"] else str(helpers / "empty"), "-d", str(output), *project["sources"], str(probe)]
                        argfile = folder / (arm + ".args")
                        argfile.write_text("\n".join(quote(v) for v in flags) + "\n", encoding="utf-8")
                        request_env = dict(env, RUST_JAVAC_WORKER=endpoints[arm])
                        start = time.perf_counter_ns()
                        compiled = subprocess.run([str(args.rust), "@" + str(argfile)], cwd=folder, env=request_env, capture_output=True, timeout=600)
                        elapsed = (time.perf_counter_ns() - start) / 1000000
                        sample = dict(project=name, arm=arm, round=number, measured=measured, ms=elapsed, exit_code=compiled.returncode)
                        report["rows"].append(sample)
                        if compiled.returncode:
                            (folder / (arm + "-compile.stderr")).write_bytes(compiled.stderr)
                            raise RuntimeError(f"{arm} compile failed; see {arm}-compile.stderr")
                        assert constant(output / "OssBenchmarkProbe.class") == value, "Stale output"
                        classes = inventory(output)
                        assert len(classes) > 1
                        for path in classes.values():
                            header = path.read_bytes()[:8]
                            assert header[:4] == b"\xca\xfe\xba\xbe" and int.from_bytes(header[6:8], "big") == project["release"] + 44, f"Bad class version: {path}"
                        sample["class_count"] = len(classes)
                        if arm == reference_arm and number == 0 and not measured:
                            contamination = {p: sorted(set(classes) & cp_names[p]) for p in project["classpath"] if set(classes) & cp_names[p]}
                            assert not contamination, f"Own classes on dependency path: {contamination}"
                            row["classpath_own_output_overlap"] = 0
                    save()
                    if number % 5 == 0 or number == count - 1:
                        print(name, "measured" if measured else "warmup", number + 1, "/", count, flush=True)
            row["inventory_reference_arm"] = reference_arm
            row["class_inventory"] = compare_inventory(out[reference_arm], out["rust_worker"])
            if args.rust_only:
                row["class_inventory"]["baseline_classes"] = row["class_inventory"].pop("native_classes")
            assert not row["class_inventory"]["missing_required_classes"], "Required target classes missing"
            for arm in arms:
                classes = inventory(out[arm])
                class_hashes = {name: digest(path) for name, path in sorted(classes.items())}
                manifest = folder / (arm + "-class-hashes.json")
                manifest.write_text(json.dumps(class_hashes, indent=2) + "\n", encoding="utf-8")
                row.setdefault("output_manifest_sha256", {})[arm] = digest(manifest)
                names = folder / (arm + "-classes.txt")
                names.write_text("\n".join(n[:-6].replace("/", ".") for n in sorted(classes) if not n.endswith("package-info.class")) + "\n", encoding="utf-8")
                cp = os.pathsep.join(map(str, [out[arm], helpers, *project.get("resource_roots", []), *project["classpath"]]))
                stdout = execute([java, "-Xverify:all", "-cp", cp, "OssWorkerVerifier", str(out[arm]), str(names), name, str(2000000 + args.rounds - 1)], folder / (arm + "-verify"))
                validation = row["validation"][arm] = dict(passed=True, stdout=stdout, all_class_origins_checked=True, functional_smoke=True)
                if project.get("smoke_java"):
                    smoke_classes = folder / "smoke-helpers"
                    execute([javac, "--release", "17", "-proc:none", "-cp", cp, "-d", str(smoke_classes), project["smoke_java"]], folder / (arm + "-smoke-compile"))
                    validation["boot_smoke"] = execute([java, "-Xverify:all", "-cp", str(smoke_classes) + os.pathsep + cp, "OssBootSmoke", str(out[arm])], folder / (arm + "-boot-smoke"))
            row["summary"] = {arm: stats([r["ms"] for r in report["rows"] if r["project"] == name and r["arm"] == arm and r["measured"]]) for arm in arms}
            if not args.rust_only:
                row["javac_over_rust_speedup"] = row["summary"]["javac_worker"]["median_ms"] / row["summary"]["rust_worker"]["median_ms"]
            if args.baseline_rust:
                row["rust_byte_identical_to_baseline"] = row["output_manifest_sha256"]["rust_worker"] == row["output_manifest_sha256"]["rust_baseline_worker"]
                candidate_hashes = json.loads((folder / "rust_worker-class-hashes.json").read_text(encoding="utf-8"))
                baseline_hashes = json.loads((folder / "rust_baseline_worker-class-hashes.json").read_text(encoding="utf-8"))
                assert set(candidate_hashes) == set(baseline_hashes), "Rust output class inventories differ"
                changed = [name for name in candidate_hashes if candidate_hashes[name] != baseline_hashes[name]]
                row["rust_code_comparisons"] = {name: compare_code(out["rust_worker"] / name, out["rust_baseline_worker"] / name) for name in changed}
                row["rust_normalized_code_equivalent"] = all(item["equivalent"] for item in row["rust_code_comparisons"].values())
                assert row["rust_normalized_code_equivalent"], "Rust candidate and baseline have different normalized class code"
                row["rust_time_reduction_percent"] = 100 * (1 - row["summary"]["rust_worker"]["median_ms"] / row["summary"]["rust_baseline_worker"]["median_ms"])
            row["status"] = "passed"
        except Exception as error:
            row["status"] = "failed"; row["error"] = str(error)
        finally:
            for arm, proc in servers.items():
                try:
                    if arm in endpoints:
                        subprocess.run([str(args.rust), "--worker-stop"], env=dict(env, RUST_JAVAC_WORKER=endpoints[arm]), capture_output=True, timeout=10)
                        proc.wait(timeout=10)
                    elif proc.poll() is None: proc.kill(); proc.wait()
                except subprocess.TimeoutExpired: proc.kill(); proc.wait()
            for log in logs: log.close()
            save()
        metric = row.get("javac_over_rust_speedup", row.get("error"))
        if args.rust_only and row["status"] == "passed":
            metric = f"Rust time reduction: {row['rust_time_reduction_percent']:.2f}%"
        print(name, row["status"], metric, flush=True)
    changed = [p for p, sha in pinned.items() if not Path(p).is_file() or digest(p) != sha]
    report["input_changes"] = changed
    report["compiler_unchanged"] = digest(args.rust) == report["compiler_sha256"]
    if args.baseline_rust:
        report["compiler_unchanged"] &= digest(args.baseline_rust) == report["baseline_compiler_sha256"]
    report["tools_unchanged"] = all(digest(ROOT / p) == sha for p, sha in report["tool_sha256"].items())
    report["status"] = "passed" if not changed and report["compiler_unchanged"] and report["tools_unchanged"] and all(p["status"] == "passed" for p in report["projects"].values()) else "failed"
    save()
    print("FINAL", report["status"], flush=True)
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
