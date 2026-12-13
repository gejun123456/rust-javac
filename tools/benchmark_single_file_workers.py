"""Compare fresh and persistent compilers on changed single-file inputs.

The prepared project layout is the one documented in benchmarks/build-tools.
Both resident servers use the SAME native Rust CLI client and v1 loopback
protocol, so client startup, argument parsing, IPC and error handling are shared.
Only the Java server's compilation implementation is javac's public Compiler API.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import struct
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
MARKER = "BUILD_BENCHMARK_MARKER"
ARMS = ("rust_process", "rust_worker", "javac_process", "javac_worker")


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def constant(path):
    data = path.read_bytes()
    assert data[:4] == b"\xca\xfe\xba\xbe"
    pool = [None] * int.from_bytes(data[8:10], "big")
    offset, index = 10, 1
    while index < len(pool):
        tag = data[offset]; offset += 1
        if tag == 1:
            length = int.from_bytes(data[offset:offset + 2], "big"); offset += 2
            pool[index] = data[offset:offset + length].decode("utf-8", errors="replace"); offset += length
        elif tag in (3, 4):
            if tag == 3: pool[index] = struct.unpack_from(">i", data, offset)[0]
            offset += 4
        elif tag in (5, 6): offset += 8; index += 1
        elif tag in (7, 8, 16, 19, 20): offset += 2
        elif tag in (9, 10, 11, 12, 17, 18): offset += 4
        elif tag == 15: offset += 3
        else: raise AssertionError((path, tag))
        index += 1
    offset += 6
    interfaces = int.from_bytes(data[offset:offset + 2], "big"); offset += 2 + interfaces * 2
    fields = int.from_bytes(data[offset:offset + 2], "big"); offset += 2
    for _ in range(fields):
        _, name, _, attributes = struct.unpack_from(">HHHH", data, offset); offset += 8
        for _ in range(attributes):
            attr, length = struct.unpack_from(">HI", data, offset); offset += 6
            if pool[name] == MARKER and pool[attr] == "ConstantValue":
                return pool[int.from_bytes(data[offset:offset + 2], "big")]
            offset += length
    raise AssertionError((path, "missing generated marker"))


def stats(values):
    return dict(samples_ms=values, median_ms=statistics.median(values),
                mean_ms=statistics.mean(values), min_ms=min(values), max_ms=max(values))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build-tools-root", required=True, type=Path)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--jdk", type=Path, default=os.environ.get("JAVA_HOME"))
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--warmups", type=int, default=40)
    parser.add_argument("--rounds", type=int, default=21)
    parser.add_argument("--baseline-rust", type=Path,
                        help="also measure an earlier Rust worker with the same current CLI client")
    parser.add_argument("--ablate-javac", action="store_true",
                        help="compare JIT+reused FM, JIT+fresh FM, and interpreter+reused FM")
    parser.add_argument("--workers-only", action="store_true",
                        help="compare current Rust, baseline Rust and javac workers; requires --baseline-rust")
    parser.add_argument("--release21", action="store_true",
                        help="compile all three cases with --release 21")
    args = parser.parse_args()
    if args.workers_only and (not args.baseline_rust or args.ablate_javac):
        parser.error("--workers-only requires --baseline-rust and excludes --ablate-javac")
    if args.baseline_rust and args.ablate_javac:
        parser.error("--baseline-rust and --ablate-javac are separate experiments")
    arms = ("javac_worker_reuse", "javac_worker_fresh", "javac_worker_xint") if args.ablate_javac else ARMS
    if args.baseline_rust:
        args.baseline_rust = args.baseline_rust.resolve()
        arms += ("rust_baseline_worker",)
    if args.workers_only:
        arms = ("rust_worker", "javac_worker", "rust_baseline_worker")
    if args.warmups < 1 or args.rounds < 3 or (args.warmups + args.rounds) * 3 >= 255:
        parser.error("invalid sample counts or Rust worker lifetime exceeded")
    args.rust = args.rust.resolve(); args.jdk = args.jdk.resolve()
    base = args.output.resolve(); base.mkdir(parents=True, exist_ok=False)
    prepared = args.build_tools_root.resolve()
    suffix = ".exe" if os.name == "nt" else ""
    java, javac = (args.jdk / "bin" / (name + suffix) for name in ("java", "javac"))
    env = os.environ.copy()
    for key in list(env):
        if key.startswith(("RUST_JAVAC_", "RUSTY_JAVAC_")) or key == "RUST_MIN_STACK": env.pop(key)
    env["JAVA_HOME"] = str(args.jdk)
    helper = ROOT / "tools/benchmark_workers/JavacWorker.java"
    helper_classes = base / "helpers"
    result = subprocess.run([str(javac), "-proc:none", "-d", str(helper_classes), str(helper)], env=env, capture_output=True)
    assert result.returncode == 0, result.stderr
    empty_cp = base / "empty-classpath"; empty_cp.mkdir()
    maven = prepared / "maven/javac"
    gradle = prepared / "gradle/javac"
    maven_cp = [maven / module / "target/classes" for module in
        ("ruoyi-admin", "ruoyi-framework", "ruoyi-system", "ruoyi-quartz", "ruoyi-generator", "ruoyi-common")]
    maven_cp += sorted((prepared / "validation/maven-dependencies").glob("*.jar"))
    assert len(maven_cp) > 100
    spring_cp = [gradle / "spring-core/build/classes/java/main", gradle / "spring-core/build/classes/kotlin/main"]
    cp_text = (gradle / "spring-core/build/benchmark-classpath.txt").read_text(encoding="utf-8").strip()
    spring_cp += [Path(path) for path in cp_text.split(os.pathsep) if path]
    cases = [
        dict(id="small", name="SingleFileProbe", binary_name="SingleFileProbe", version=17, host=False,
             text="public class SingleFileProbe { public static void main(String[] a) { System.out.println(BUILD_BENCHMARK_MARKER + \":\" + java.util.List.of(1,2).size()); } }\n", cp=[empty_cp]),
        dict(id="ruoyi_controller", name="SysIndexController", binary_name="com.ruoyi.web.controller.system.SysIndexController", version=8, host=True,
             original=maven / "ruoyi-admin/src/main/java/com/ruoyi/web/controller/system/SysIndexController.java", cp=maven_cp),
        dict(id="spring_number_utils", name="NumberUtils", binary_name="org.springframework.util.NumberUtils", version=17, host=False,
             original=gradle / "spring-core/src/main/java/org/springframework/util/NumberUtils.java", cp=spring_cp),
    ]
    pinned = {}
    for case in cases:
        if args.release21:
            case["version"], case["host"] = 21, False
        if "original" in case: case["text"] = case["original"].read_text(encoding="utf-8")
        case["source"] = base / "inputs" / case["id"] / (case["name"] + ".java")
        case["source"].parent.mkdir(parents=True)
        for item in case["cp"]:
            assert item.exists(), item
            if item.is_file(): pinned[str(item)] = digest(item)
            else:
                for cls in item.rglob("*.class"): pinned[str(cls)] = digest(cls)
    report = dict(status="in_progress", compiler_sha256=digest(args.rust),
        jdk_release=(args.jdk / "release").read_text(), warmups=args.warmups, measured_rounds=args.rounds,
        protocol="Fresh JVM/process arms include startup. Resident Rust and javac both use the SAME native Rust CLI frontend and authenticated loopback protocol. javac reuses a public JavaCompiler and StandardJavaFileManager per platform profile, with a new compilation task/context per request. All cases compile exactly one edited explicit source file, no implicit compilation, fixed immutable binary dependencies. 40 resident warmup requests per case by default; all measured samples retained; rotating compiler order; output ConstantValue verified after every request. No Maven/Gradle or unit-test execution inside timing.",
        javac_ablation=args.ablate_javac,
        rows=[], validation=[], cases=[dict(id=c["id"], source_lines=len(c["text"].splitlines()),
            source_sha256=hashlib.sha256(c["text"].encode()).hexdigest(), java_version=c["version"], host_platform=c["host"],
            classpath_entries=len(c["cp"]), binary_name=c["binary_name"]) for c in cases])
    if args.ablate_javac:
        report["protocol"] = "Three resident JVMs: default JIT with reused file managers, default JIT with fresh file managers, and -Xint with reused file managers. All use the same native Rust CLI and loopback protocol. New compilation task/context and a changed single source for every request; fixed binary dependencies; rotating order; all samples retained. A fresh file manager still benefits from VM-wide JRT/OS caches."
    if args.baseline_rust:
        report["baseline_compiler_sha256"] = digest(args.baseline_rust)
        report["protocol"] += " An earlier Rust server is measured in the same rotating sequence using the current CLI client. All measured Rust arms must emit identical class bytes for each measured input."
    if args.workers_only:
        report["protocol"] = "Three resident servers (current Rust, baseline Rust, javac), same current native CLI and rotating measured order. Changed single explicit source, fresh output directories, no implicit sources or annotation processing. All measured Rust arms must emit identical main-class bytes. Class version and edited ConstantValue checked after every request, runtime and own class origin verified outside timing. No fresh JVM/process timing, build tools or unit tests."
    report["timing_arms"] = list(arms)
    report["tool_sha256"] = {path.relative_to(ROOT).as_posix(): digest(path) for path in [Path(__file__).resolve(), helper]}
    (base / "pinned-inputs.json").write_text(json.dumps(pinned, indent=2))
    def save(): (base / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    logs, workers, endpoints = [], {}, {}
    try:
        servers = [("rust_worker", [str(args.rust), "--worker"]),
                   ("javac_worker", [str(java), "-cp", str(helper_classes), "JavacWorker"])]
        if args.baseline_rust:
            servers.append(("rust_baseline_worker", [str(args.baseline_rust), "--worker"]))
        if args.ablate_javac:
            servers = [("javac_worker_reuse", [str(java), "-cp", str(helper_classes), "JavacWorker"]),
                       ("javac_worker_fresh", [str(java), "-cp", str(helper_classes), "JavacWorker", "--fresh-file-manager"]),
                       ("javac_worker_xint", [str(java), "-Xint", "-cp", str(helper_classes), "JavacWorker"])]
        for arm, command in servers:
            log = (base / (arm + ".stderr")).open("wb"); logs.append(log)
            process = subprocess.Popen(command, cwd=base, env=env, stdout=subprocess.PIPE, stderr=log, text=True)
            workers[arm] = process
            ready = process.stdout.readline().strip()
            assert ready.startswith("RUST_JAVAC_WORKER="), (arm, ready)
            endpoints[arm] = ready.split("=", 1)[1]
        for case in cases:
            def run(arm, number, measured):
                value = (2000000 if measured else 1000000) + number
                found = re.search(r"public\s+(?:(?:abstract|final)\s+)?class\s+" + case["name"] + r"\b[^\{]*\{", case["text"])
                assert found
                text = case["text"][:found.end()] + f"\n    private static final int {MARKER} = {value};\n" + case["text"][found.end():]
                case["source"].write_text(text, encoding="utf-8")
                output = base / "classes" / case["id"] / arm
                output = output.resolve()
                assert output.is_relative_to(base) and output.parent == (base / "classes" / case["id"]).resolve(), "Unsafe output cleanup"
                if output.exists(): shutil.rmtree(output)
                flags = ["-source", str(case["version"]), "-target", str(case["version"])] if case["host"] else ["--release", str(case["version"])]
                flags += ["-proc:none", "-encoding", "UTF-8", "-implicit:none", "-sourcepath", "", "-g", "-parameters",
                          "-cp", os.pathsep.join(map(str, case["cp"])), "-d", str(output), str(case["source"])]
                child_env = env.copy()
                if arm in endpoints: child_env["RUST_JAVAC_WORKER"] = endpoints[arm]
                command = [str(javac if arm == "javac_process" else args.rust), *flags]
                start = time.perf_counter_ns()
                result = subprocess.run(command, cwd=case["source"].parent, env=child_env, capture_output=True, timeout=120)
                milliseconds = (time.perf_counter_ns() - start) / 1000000
                assert result.returncode == 0, (case["id"], arm, result.stderr.decode(errors="replace"))
                cls = output / (case["binary_name"].replace(".", "/") + ".class")
                assert constant(cls) == value, (case["id"], arm, number, "stale output")
                assert int.from_bytes(cls.read_bytes()[6:8], "big") == case["version"] + 44
                report["rows"].append(dict(case=case["id"], arm=arm, round=number, measured=measured, ms=milliseconds,
                    class_sha256=digest(cls), exit_code=result.returncode))
                return output
            for arm in arms: run(arm, 0, False)
            for n in range(1, args.warmups):
                for arm in endpoints: run(arm, n, False)
                if n % 10 == 0: print(case["id"], "warmup", n, flush=True)
            for n in range(args.rounds):
                order = arms[n % len(arms):] + arms[:n % len(arms)]
                for arm in order: run(arm, n, True)
                rust_rows = [r for r in report["rows"] if r["case"]==case["id"] and r["round"]==n and r["measured"] and r["arm"].startswith("rust_")]
                if not args.ablate_javac:
                    assert len({r["class_sha256"] for r in rust_rows}) == 1, "Rust modes generated different bytes"
                save()
                print(case["id"], "measured", n + 1, "/", args.rounds, flush=True)
            # Runtime verification is deliberately outside timing. Use emitted
            # output before dependency classes and confirm its code-source origin.
            verify_source = base / "VerifySingle.java"
            if not verify_source.exists():
                verify_source.write_text('''import java.io.File;
public class VerifySingle {
 public static void main(String[] a) throws Exception {
  Class<?> c=Class.forName(a[0],false,VerifySingle.class.getClassLoader());
  if(!new File(c.getProtectionDomain().getCodeSource().getLocation().toURI()).getCanonicalFile().equals(new File(a[1]).getCanonicalFile())) throw new AssertionError("wrong origin");
  c.getDeclaredConstructors();c.getDeclaredFields();c.getDeclaredMethods();
  if(a[0].equals("SingleFileProbe")) c.getMethod("main",String[].class).invoke(null,(Object)new String[0]);
  if(a[0].equals("org.springframework.util.NumberUtils")) {
   Object n=c.getMethod("parseNumber",String.class,Class.class).invoke(null,"42",Integer.class);
   if(!n.equals(42))throw new AssertionError("wrong parse result"); System.out.println("number=42");
  }
  System.out.println("verified="+a[0]);
 }
}
''', encoding="utf-8")
                result = subprocess.run([str(javac), "--release", "8", "-proc:none", "-d", str(helper_classes), str(verify_source)], env=env, capture_output=True)
                assert result.returncode == 0, result.stderr
            observed = []
            for arm in arms:
                output = base / "classes" / case["id"] / arm
                cp = os.pathsep.join(map(str, [output, helper_classes, *case["cp"]]))
                result = subprocess.run([str(java), "-Xverify:all", "-cp", cp, "VerifySingle", case["binary_name"], str(output)], env=env, capture_output=True, timeout=60)
                assert result.returncode == 0, (case["id"], arm, result.stderr)
                observed.append(result.stdout)
                report["validation"].append(dict(case=case["id"], arm=arm, passed=True, stdout=result.stdout.decode(),
                    source_origin_checked=True, class_major_checked=True))
            assert len(set(observed)) == 1, (case["id"], observed)
        assert all(digest(Path(path)) == expected for path, expected in pinned.items()), "dependencies changed"
        assert digest(args.rust) == report["compiler_sha256"], "compiler changed"
        if args.baseline_rust:
            assert digest(args.baseline_rust) == report["baseline_compiler_sha256"], "baseline compiler changed"
        assert all(digest(ROOT / path) == sha for path, sha in report["tool_sha256"].items()), "benchmark tools changed"
        report["immutable_dependencies_verified"] = True
        report["summary"] = {}
        for case in cases:
            samples = {arm: stats([r["ms"] for r in report["rows"] if r["case"]==case["id"] and r["arm"]==arm and r["measured"]]) for arm in arms}
            report["summary"][case["id"]] = dict(arms=samples)
            if not args.ablate_javac:
                report["summary"][case["id"]]["rust_worker_over_javac_worker_time_ratio"] = samples["rust_worker"]["median_ms"]/samples["javac_worker"]["median_ms"]
                if "rust_process" in samples:
                    report["summary"][case["id"]]["rust_warm_vs_fresh_time_reduction_percent"] = 100*(1-samples["rust_worker"]["median_ms"]/samples["rust_process"]["median_ms"])
            if args.baseline_rust:
                report["summary"][case["id"]]["rust_worker_vs_baseline_time_reduction_percent"] = 100*(1-samples["rust_worker"]["median_ms"]/samples["rust_baseline_worker"]["median_ms"])
        report["status"] = "completed"; save()
        print(json.dumps(report["summary"]), flush=True)
    finally:
        for arm, process in workers.items():
            try:
                if arm in endpoints:
                    child_env = dict(env, RUST_JAVAC_WORKER=endpoints[arm])
                    subprocess.run([str(args.rust), "--worker-stop"], env=child_env, capture_output=True, timeout=10)
                    process.wait(timeout=10)
                else:
                    process.kill(); process.wait()
            except subprocess.TimeoutExpired:
                process.kill(); process.wait()
        for log in logs: log.close()
        save()


if __name__ == "__main__": main()
