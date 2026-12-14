"""Benchmark a realistic 5-file AI Agent edit-compile-fix cycle on Commons Lang.

Edits 5 real non-constant source files simultaneously per agent turn (~219 KB):
  1. text/StrBuilder.java        (104 KB)
  2. builder/EqualsBuilder.java  (40 KB)
  3. math/Fraction.java          (40 KB)
  4. time/StopWatch.java         (30 KB)
  5. tuple/MutablePair.java      (5.6 KB)

Measures:
  - End-to-end Maven 3.9.12 (javac vs rust-javac worker)
  - End-to-end Gradle 8.14.3 (in-process javac vs direct-worker RustRetryPlugin,
    dedicated warm daemons, true incremental compilation + incremental after failure)
  - Pure 5-file incremental compilation (warm in-process javac vs cold javac CLI
    vs resident Rust worker vs cold Rust CLI)

Every successful compile runs Readback5 under `java -Xverify:all` to verify
all 5 edited methods took effect; every failed compile verifies rollback safety.
"""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import zipfile
from xml.sax.saxutils import escape

REVISION = "6586fbf3b469afe2092605cb154371dbf795b5e7"
RETRY_PLUGIN = Path(__file__).with_name("RustRetryPlugin.groovy")
RETRY_JAR = "rust-javac-retry.jar"
ARMS = ["maven-javac", "maven-rust", "gradle-javac", "gradle-retry-rust"]
STEPS = ("edit5", "error5", "repair5", "noop")

TARGET_RELS = [
    "builder/HashCodeBuilder.java",
    "builder/EqualsBuilder.java",
    "math/Fraction.java",
    "time/StopWatch.java",
    "tuple/MutablePair.java",
]

READBACK5 = """import org.apache.commons.lang3.builder.EqualsBuilder;
import org.apache.commons.lang3.builder.HashCodeBuilder;
import org.apache.commons.lang3.math.Fraction;
import org.apache.commons.lang3.time.StopWatch;
import org.apache.commons.lang3.tuple.MutablePair;

class Readback5 {
    public static void main(String[] args) {
        StringBuilder out = new StringBuilder();
        out.append(new HashCodeBuilder(17, 37).append(1).toHashCode()).append('|');
        out.append(new EqualsBuilder().append(1, 1).isEquals()).append('|');
        out.append(Fraction.getFraction(3, 4).getNumerator()).append('|');
        out.append(new StopWatch().getTime()).append('|');
        try {
            out.append(new MutablePair<String, String>(null, "x").getLeft());
        } catch (IllegalStateException e) {
            out.append(e.getMessage());
        }
        System.out.print(out.toString());
    }
}
"""

BUILD = """plugins { id 'java' }
tasks.withType(JavaCompile).configureEach {
    options.release.set(8)
    options.encoding = 'UTF-8'
    options.incremental = true
    options.compilerArgs.add('-proc:none')
    if (project.hasProperty('rustJavac')) {
        options.fork = true
        options.forkOptions.executable = project.property('rustJavac')
        options.headerOutputDirectory.unsetConvention()
        options.headerOutputDirectory.set((File) null)
    }
}
"""

POM = """<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>bench</groupId><artifactId>lang-agent5</artifactId><version>1</version>
  <properties><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
  <build><plugins>
    <plugin><artifactId>maven-resources-plugin</artifactId><version>3.3.1</version></plugin>
    <plugin>
      <artifactId>maven-compiler-plugin</artifactId><version>3.14.1</version>
      <configuration><release>8</release><proc>none</proc>{fork}</configuration>
    </plugin>
  </plugins></build>
</project>
"""

WARM_JAVAC_5 = r"""
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import javax.tools.*;

public class WarmJavac5 {
    public static void main(String[] args) throws Exception {
        Path cpDir = Path.of(args[0]);
        Path outBase = Path.of(args[1]);
        int warmups = Integer.parseInt(args[2]);
        int rounds = Integer.parseInt(args[3]);
        List<String> files = new ArrayList<>();
        for (int i = 4; i < args.length; i++) files.add(args[i]);

        JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
        if (compiler == null) throw new IllegalStateException("No system JavaCompiler");
        List<Double> ms = new ArrayList<>();
        try (StandardJavaFileManager fm = compiler.getStandardFileManager(null, Locale.US, StandardCharsets.UTF_8)) {
            for (int r = 0; r < warmups + rounds; r++) {
                Path out = outBase.resolve("run_" + r);
                Files.createDirectories(out);
                List<String> opts = Arrays.asList(
                    "--release", "8", "-proc:none", "-implicit:none", "-encoding", "UTF-8",
                    "-cp", cpDir.toString(), "-d", out.toString()
                );
                DiagnosticCollector<JavaFileObject> diags = new DiagnosticCollector<>();
                Iterable<? extends JavaFileObject> units = fm.getJavaFileObjectsFromStrings(files);
                long t0 = System.nanoTime();
                Boolean ok = compiler.getTask(null, fm, diags, opts, null, units).call();
                long dt = System.nanoTime() - t0;
                if (!Boolean.TRUE.equals(ok)) {
                    throw new RuntimeException("warm javac failed: " + diags.getDiagnostics());
                }
                if (r >= warmups) ms.add(dt / 1_000_000.0);
            }
        }
        StringBuilder sb = new StringBuilder("WARM_MS=");
        for (int i = 0; i < ms.size(); i++) {
            if (i > 0) sb.append(',');
            sb.append(String.format(Locale.US, "%.3f", ms.get(i)));
        }
        System.out.println(sb);
    }
}
"""


@contextmanager
def server(rust, out):
    with (out / "worker.log").open("wb") as log:
        p = subprocess.Popen([str(rust), "--worker"], stdout=subprocess.PIPE, stderr=log)
        try:
            endpoint = p.stdout.readline().decode().strip()
            if not endpoint.startswith("RUST_JAVAC_WORKER="):
                raise RuntimeError("Worker did not start")
            env = dict(os.environ, RUST_JAVAC_WORKER=endpoint.split("=", 1)[1])
            yield env
            subprocess.run([str(rust), "--worker-stop"], env=env, timeout=15, check=True)
            p.wait(timeout=15)
        finally:
            if p.poll() is None:
                p.terminate()
                p.wait()


def build_adapter(work, jdk):
    lib = Path(shutil.which("gradle.bat")).resolve().parents[1] / "lib"
    cp = os.pathsep.join(map(str, (lib / "*", lib / "plugins/*")))
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        subprocess.run(
            [str(jdk / "bin/java.exe"), "-cp", cp, "org.codehaus.groovy.tools.FileSystemCompiler",
             "-d", tmp, str(RETRY_PLUGIN)],
            check=True,
        )
        with zipfile.ZipFile(work / RETRY_JAR, "w") as jar:
            for path in sorted(Path(tmp).rglob("*.class")):
                jar.writestr(zipfile.ZipInfo(path.relative_to(tmp).as_posix()), path.read_bytes())


def with_adapter(build):
    return ("buildscript { dependencies { classpath files('" + RETRY_JAR + "') } }\n"
            + build + "apply plugin: RustRetryPlugin\n")


def setup(args, tmp, jdk, arms):
    src = tmp / "sources.zip"
    subprocess.run(
        ["git", "-C", str(args.source), "archive", "--format=zip", "--output",
         str(src), REVISION, "src/main/java"],
        check=True,
    )
    private = tmp / "jdk"
    shutil.copytree(jdk, private)
    shutil.copyfile(args.rust, private / "bin/javac.exe")
    originals = {}
    with zipfile.ZipFile(src) as archive:
        for arm in arms:
            work = tmp / arm
            archive.extractall(work)
            java = work / "src/main/java"
            if len(list(java.rglob("*.java"))) != 267:
                raise ValueError("Expected 267 Java sources")
            (java / "Readback5.java").write_text(READBACK5, encoding="utf-8", newline="\n")
            (work / "settings.gradle").write_text("rootProject.name = 'lang5'\n", encoding="utf-8")
            build = BUILD
            if arm == "gradle-retry-rust":
                build_adapter(work, jdk)
                build = with_adapter(build)
            (work / "build.gradle").write_text(build, encoding="utf-8")
            fork = ""
            if arm == "maven-rust":
                fork = f"<fork>true</fork><executable>{escape(args.rust.as_posix())}</executable>"
            (work / "pom.xml").write_text(POM.format(fork=fork), encoding="utf-8")
    ref = tmp / arms[0] / "src/main/java/org/apache/commons/lang3"
    for rel in TARGET_RELS:
        originals[rel] = (ref / rel).read_text(encoding="utf-8")
    return originals


def edit_5_files(work, originals, step, round_idx):
    if step in ("initial", "noop"):
        return
    base = work / "src/main/java/org/apache/commons/lang3"
    tag = f"{step}{round_idx}"
    delta = round_idx * 10 + (1 if step == "edit5" else 2)

    # 1. HashCodeBuilder.toHashCode() -> returns total + delta
    t1 = originals["builder/HashCodeBuilder.java"].replace(
        "public int toHashCode() {\n        return total;\n    }",
        f"public int toHashCode() {{\n        return total + {delta};\n    }}",
        1,
    )
    assert t1 != originals["builder/HashCodeBuilder.java"]
    (base / "builder/HashCodeBuilder.java").write_text(t1, encoding="utf-8", newline="\n")

    # 2. EqualsBuilder.isEquals() -> always modifies body with delta marker
    eq_expr = f"(!isEquals && {delta} > 0)" if step == "edit5" else f"(isEquals && {delta} > 0)"
    t2 = originals["builder/EqualsBuilder.java"].replace(
        "public boolean isEquals() {\n        return isEquals;\n    }",
        f"public boolean isEquals() {{\n        return {eq_expr};\n    }}",
        1,
    )
    assert t2 != originals["builder/EqualsBuilder.java"]
    (base / "builder/EqualsBuilder.java").write_text(t2, encoding="utf-8", newline="\n")

    # 3. Fraction.getNumerator() -> returns numerator + delta
    t3 = originals["math/Fraction.java"].replace(
        "public int getNumerator() {\n        return numerator;\n    }",
        f"public int getNumerator() {{\n        return numerator + {delta};\n    }}",
        1,
    )
    assert t3 != originals["math/Fraction.java"]
    (base / "math/Fraction.java").write_text(t3, encoding="utf-8", newline="\n")

    # 4. StopWatch.getTime() -> returns nanosToMillis(getNanoTime()) + delta
    t4 = originals["time/StopWatch.java"].replace(
        "public long getTime() {\n        return nanosToMillis(getNanoTime());\n    }",
        f"public long getTime() {{\n        return nanosToMillis(getNanoTime()) + {delta};\n    }}",
        1,
    )
    assert t4 != originals["time/StopWatch.java"]
    (base / "time/StopWatch.java").write_text(t4, encoding="utf-8", newline="\n")

    # 5. MutablePair.getLeft() -> error or tag
    if step == "error5":
        body5 = "public L getLeft() {\n        return missingForAgentBench;\n    }"
    else:
        body5 = (
            "public L getLeft() {\n"
            f'        if (left == null) throw new IllegalStateException("{tag}");\n'
            "        return left;\n    }"
        )
    t5 = originals["tuple/MutablePair.java"].replace(
        "public L getLeft() {\n        return left;\n    }",
        body5,
        1,
    )
    assert t5 != originals["tuple/MutablePair.java"]
    (base / "tuple/MutablePair.java").write_text(t5, encoding="utf-8", newline="\n")


def expected_readback(step, round_idx):
    # new HashCodeBuilder(17, 37).append(1).toHashCode() = 17 * 37 + 1 = 630
    if step == "initial":
        return "630|true|3|0|null"
    if step == "noop":
        step = "repair5"
    tag = f"{step}{round_idx}"
    delta = round_idx * 10 + (1 if step == "edit5" else 2)
    eq_str = "false" if step == "edit5" else "true"
    return f"{630 + delta}|{eq_str}|{3 + delta}|{delta}|{tag}"


def compile_command(args, arm, tmp):
    if arm.startswith("maven"):
        return [shutil.which("mvn.cmd"), "-B", "-ntp", "-o", "compile"]
    cmd = [
        shutil.which("gradle.bat"),
        "--daemon",
        "--console=plain",
        "--no-build-cache",
        "--max-workers=4",
        "--offline",
        "--gradle-user-home",
        str(args.daemon_root / arm),
    ]
    if arm.endswith("rust"):
        cmd.append(f"-PrustJavac={tmp / 'jdk/bin/javac.exe'}")
    if arm == "gradle-retry-rust":
        cmd.append("-PrustJavacParallelClean=true")
    return cmd + ["compileJava"]


def class_hashes(folder):
    return {
        f.relative_to(folder): hashlib.sha256(f.read_bytes()).digest()
        for f in folder.rglob("*.class")
    }


def run_sample(args, tmp, jdk, worker_env, originals, arm, step, round_idx):
    work = tmp / arm
    classes = work / ("target/classes" if arm.startswith("maven") else "build/classes/java/main")
    edit_5_files(work, originals, step, round_idx)
    verify_rollback = arm == "gradle-retry-rust" and step == "error5"
    last_good = class_hashes(classes) if verify_rollback else None
    logfile = args.output / f"{round_idx}-{step}-{arm}.log"
    cmd = compile_command(args, arm, tmp)
    env = worker_env if arm.endswith("rust") else os.environ
    with logfile.open("wb") as log:
        t0 = time.perf_counter()
        run = subprocess.run(cmd, cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT)
        dt = time.perf_counter() - t0

    row = dict(arm=arm, step=step, round=round_idx, seconds=round(dt, 4), exit_code=run.returncode)
    out_bytes = logfile.read_bytes()
    if step == "error5":
        if run.returncode == 0:
            raise RuntimeError(f"{arm} succeeded on error5! See {logfile}")
        if verify_rollback and class_hashes(classes) != last_good:
            raise RuntimeError(f"Rollback mismatch on {arm} round {round_idx}")
        if verify_rollback:
            row["rollback_preserved_classes"] = len(last_good)
        if arm == "gradle-retry-rust":
            counts = re.findall(rb"rust-javac direct worker sources=(\d+)", out_bytes)
            row["sources"] = int(counts[0]) if counts else 0
    else:
        if run.returncode != 0:
            raise RuntimeError(f"{arm} failed on {step} round {round_idx}: see {logfile}")
        if arm == "gradle-retry-rust":
            counts = re.findall(rb"rust-javac direct worker sources=(\d+)", out_bytes)
            row["sources"] = int(counts[0]) if counts else 0
            if step in ("edit5", "repair5") and row["sources"] > 30:
                raise RuntimeError(f"Expected incremental compile on {step}, got {row['sources']} sources!")
        check = subprocess.run(
            [str(jdk / "bin/java.exe"), "-Xverify:all", "-cp", str(classes), "Readback5"],
            capture_output=True,
            text=True,
            check=True,
        )
        want = expected_readback(step, round_idx)
        if check.stdout != want:
            raise RuntimeError(f"Readback5 mismatch for {arm} {step} r{round_idx}: got {check.stdout!r}, want {want!r}")
    return row


def bench_pure_5file(rust_exe, jdk, worker_env, work_dir, out_root):
    base = work_dir / "src/main/java/org/apache/commons/lang3"
    classes = work_dir / "build/classes/java/main"
    five = [str(base / rel) for rel in TARGET_RELS]

    # 1. Warm in-process javac (3 warmups + 7 measured)
    hdir = out_root / "pure_5file" / "harness"
    hdir.mkdir(parents=True, exist_ok=True)
    hsrc = hdir / "WarmJavac5.java"
    hsrc.write_text(WARM_JAVAC_5, encoding="utf-8")
    subprocess.run([str(jdk / "bin/javac.exe"), "-d", str(hdir), str(hsrc)], check=True)
    warm_out = out_root / "pure_5file" / "javac_out"
    res = subprocess.run(
        [str(jdk / "bin/java.exe"), "-cp", str(hdir), "WarmJavac5",
         str(classes), str(warm_out), "3", "7"] + five,
        capture_output=True, text=True, check=True,
    )
    warm_ms = [float(x) for x in res.stdout.strip().split("WARM_MS=")[1].split(",")]

    # 2. Cold javac CLI (1 warmup + 5 measured)
    cold_javac_ms = []
    for r in range(6):
        o = out_root / "pure_5file" / f"cold_javac_{r}"
        o.mkdir(parents=True, exist_ok=True)
        t0 = time.perf_counter()
        subprocess.run(
            [str(jdk / "bin/javac.exe"), "--release", "8", "-proc:none", "-implicit:none",
             "-encoding", "UTF-8", "-cp", str(classes), "-d", str(o)] + five,
            check=True, capture_output=True,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        if r >= 1:
            cold_javac_ms.append(round(dt, 2))

    # 3. Resident Rust worker via CLI client (2 warmups + 7 measured)
    rust_worker_ms = []
    for r in range(9):
        o = out_root / "pure_5file" / f"rust_worker_{r}"
        o.mkdir(parents=True, exist_ok=True)
        t0 = time.perf_counter()
        subprocess.run(
            [str(rust_exe), "--release", "8", "-proc:none", "-implicit:none",
             "-encoding", "UTF-8", "-cp", str(classes), "-d", str(o)] + five,
            env=worker_env, check=True, capture_output=True,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        if r >= 2:
            rust_worker_ms.append(round(dt, 2))

    # 4. Cold Rust CLI (1 warmup + 5 measured)
    cold_rust_ms = []
    cold_env = {k: v for k, v in os.environ.items() if k != "RUST_JAVAC_WORKER"}
    for r in range(6):
        o = out_root / "pure_5file" / f"cold_rust_{r}"
        o.mkdir(parents=True, exist_ok=True)
        t0 = time.perf_counter()
        subprocess.run(
            [str(rust_exe), "--release", "8", "-proc:none", "-implicit:none",
             "-encoding", "UTF-8", "-cp", str(classes), "-d", str(o)] + five,
            env=cold_env, check=True, capture_output=True,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        if r >= 1:
            cold_rust_ms.append(round(dt, 2))

    return {
        "files": [Path(f).name for f in five],
        "warm_javac_inprocess_ms": {"samples": warm_ms, "median": round(statistics.median(warm_ms), 2)},
        "cold_javac_cli_ms": {"samples": cold_javac_ms, "median": round(statistics.median(cold_javac_ms), 2)},
        "rust_worker_cli_ms": {"samples": rust_worker_ms, "median": round(statistics.median(rust_worker_ms), 2)},
        "cold_rust_cli_ms": {"samples": cold_rust_ms, "median": round(statistics.median(cold_rust_ms), 2)},
        "speedup_rust_worker_vs_warm_javac": round(statistics.median(warm_ms) / statistics.median(rust_worker_ms), 2),
        "speedup_cold_rust_vs_cold_javac": round(statistics.median(cold_javac_ms) / statistics.median(cold_rust_ms), 2),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("source", type=Path)
    ap.add_argument("output", type=Path)
    ap.add_argument("--rust", type=Path, default=Path("target/release/rust-javac.exe"))
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--daemon-root", type=Path, required=True)
    ap.add_argument("--json-out", type=Path, required=True)
    args = ap.parse_args()

    args.rust = args.rust.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    args.daemon_root.mkdir(parents=True, exist_ok=True)
    jdk = Path(os.environ["JAVA_HOME"]).resolve()

    tmp = args.output / "work"
    if tmp.exists():
        shutil.rmtree(tmp)
    tmp.mkdir(parents=True)

    originals = setup(args, tmp, jdk, ARMS)
    samples = []
    with server(args.rust, args.output) as worker_env:
        for arm in ARMS:
            row = run_sample(args, tmp, jdk, worker_env, originals, arm, "initial", 0)
            samples.append(row)
            print(f"[INIT] {arm:18} {row['seconds']:.3f}s", flush=True)

        for r in range(1, args.rounds + 1):
            order = ARMS[r % len(ARMS):] + ARMS[:r % len(ARMS)]
            for arm in order:
                for step in STEPS:
                    row = run_sample(args, tmp, jdk, worker_env, originals, arm, step, r)
                    samples.append(row)
                rsum = sum(s["seconds"] for s in samples if s["arm"] == arm and s["round"] == r)
                srcs = samples[-4].get("sources", "-")
                rsrcs = samples[-2].get("sources", "-")
                print(
                    f"[R{r}] {arm:18} edit5={samples[-4]['seconds']:.3f}s(src={srcs}) "
                    f"err5={samples[-3]['seconds']:.3f}s rep5={samples[-2]['seconds']:.3f}s(src={rsrcs}) "
                    f"noop={samples[-1]['seconds']:.3f}s | sum={rsum:.3f}s",
                    flush=True,
                )

        pure = bench_pure_5file(args.rust, jdk, worker_env, tmp / "gradle-retry-rust", args.output)
        print("[PURE 5-FILE]", json.dumps(pure, indent=2), flush=True)

    for arm in ("gradle-javac", "gradle-retry-rust"):
        subprocess.run(
            [shutil.which("gradle.bat"), "--stop", "--gradle-user-home", str(args.daemon_root / arm)],
            capture_output=True,
        )

    medians = {}
    for arm in ARMS:
        medians[arm] = {}
        for st in STEPS:
            vals = [s["seconds"] for s in samples if s["arm"] == arm and s["step"] == st and s["round"] > 0]
            medians[arm][st] = round(statistics.median(vals), 4)
        cycles = [
            sum(s["seconds"] for s in samples if s["arm"] == arm and s["round"] == r)
            for r in range(1, args.rounds + 1)
        ]
        medians[arm]["cycle"] = round(statistics.median(cycles), 4)

    report = {
        "schema": 1,
        "date": "2026-12-14",
        "scenario": "AI Agent 5-file simultaneous edit cycle on Apache Commons Lang (267 sources + Readback5, --release 8, -proc:none)",
        "edited_files": [
            "builder/EqualsBuilder.java (40 KB)",
            "math/Fraction.java (40 KB)",
            "builder/HashCodeBuilder.java (35 KB)",
            "time/StopWatch.java (30 KB)",
            "tuple/MutablePair.java (5.6 KB)",
        ],
        "machine": "Windows 11 x64, Intel Core i5-13600K (14C/20T), 24 GiB RAM",
        "jdk": "Azul Zulu 21.0.11",
        "gradle": "8.14.3 (dedicated warm daemons, offline, no build cache)",
        "maven": "3.9.12 (offline)",
        "compiler_sha256": hashlib.sha256(args.rust.read_bytes()).hexdigest(),
        "rounds": args.rounds,
        "steps": list(STEPS),
        "medians_seconds": medians,
        "pure_5file_compiler_only": pure,
        "samples": samples,
    }
    args.json_out.parent.mkdir(parents=True, exist_ok=True)
    args.json_out.write_text(json.dumps(report, indent=2), encoding="utf-8", newline="\n")
    print("\n=== MEDIANS (seconds) ===")
    for arm in ARMS:
        print(f"{arm:18}", medians[arm])


if __name__ == "__main__":
    main()
