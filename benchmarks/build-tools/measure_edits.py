"""Time repeated edit/compile cycles on identical Commons Lang sources, on Windows."""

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

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from compare_classfiles import read_class

REVISION = "6586fbf3b469afe2092605cb154371dbf795b5e7"
ARMS = ["maven-javac", "maven-rust", "gradle-javac", "gradle-rust"]
RETRY_ARM = "gradle-retry-rust"
RETRY_PLUGIN = Path(__file__).with_name("RustRetryPlugin.groovy")
RETRY_JAR = "rust-javac-retry.jar"
STEPS = ("method", "noop", "constant", "error", "retry")
PROBE = """import org.apache.commons.lang3.StringUtils;
import org.apache.commons.lang3.tuple.MutablePair;

class Readback {
    public static void main(String[] args) {
        System.out.print(StringUtils.SPACE + "#");
        try {
            System.out.print(new MutablePair<String, String>(null, "x").getLeft());
        } catch (IllegalStateException e) {
            System.out.print(e.getMessage());
        }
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
  <groupId>bench</groupId><artifactId>lang</artifactId><version>1</version>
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


@contextmanager
def server(rust, out):
    with (out / "worker.log").open("wb") as log:
        p = subprocess.Popen([rust, "--worker"], stdout=subprocess.PIPE, stderr=log)
        try:
            endpoint = p.stdout.readline().decode().strip()
            if not endpoint.startswith("RUST_JAVAC_WORKER="):
                raise RuntimeError("Worker did not start")
            env = dict(os.environ, RUST_JAVAC_WORKER=endpoint.split("=", 1)[1])
            yield env
            subprocess.run([rust, "--worker-stop"], env=env, timeout=15, check=True)
            p.wait(timeout=15)
        finally:
            if p.poll() is None:
                p.terminate()
                p.wait()


def build_adapter(work, jdk):
    """Compile once, outside the timer, using only Gradle's bundled libraries."""
    lib = Path(shutil.which("gradle.bat")).resolve().parents[1] / "lib"
    if not (lib / "gradle-core-8.14.3.jar").is_file():
        raise RuntimeError("The retry plugin requires Gradle 8.14.3")
    cp = os.pathsep.join(map(str, (lib / "*", lib / "plugins/*")))
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        subprocess.run([jdk / "bin/java.exe", "-cp", cp, "org.codehaus.groovy.tools.FileSystemCompiler",
                        "-d", tmp, RETRY_PLUGIN], check=True)
        with zipfile.ZipFile(work / RETRY_JAR, "w") as jar:
            for path in sorted(Path(tmp).rglob("*.class")):
                jar.writestr(zipfile.ZipInfo(path.relative_to(tmp).as_posix()), path.read_bytes())


def with_adapter(build):
    return ("buildscript { dependencies { classpath files('" + RETRY_JAR + "') } }\n"
            + build + "apply plugin: RustRetryPlugin\n")


def setup(args, tmp, jdk, arms):
    src = tmp / "sources.zip"
    subprocess.run(["git", "-C", args.source, "archive", "--format=zip", "--output",
                    src, REVISION, "src/main/java"], check=True)
    private = tmp / "jdk"
    shutil.copytree(jdk, private)
    shutil.copyfile(args.rust, private / "bin/javac.exe")
    with zipfile.ZipFile(src) as archive:
        for arm in arms:
            work = tmp / arm
            archive.extractall(work)
            java = work / "src/main/java"
            if len(list(java.rglob("*.java"))) != 267:
                raise ValueError("Expected 267 Java sources")
            (java / "Readback.java").write_text(PROBE, encoding="utf-8")
            (work / "settings.gradle").write_text("rootProject.name = 'lang'\n")
            build = BUILD
            if arm == RETRY_ARM:
                build_adapter(work, jdk)
                build = with_adapter(build)
            (work / "build.gradle").write_text(build)
            fork = ""
            if arm == "maven-rust":
                fork = f"<fork>true</fork><executable>{escape(args.rust.as_posix())}</executable>"
            (work / "pom.xml").write_text(POM.format(fork=fork), encoding="utf-8")


def compile_command(args, arm, offline, tmp):
    if arm.startswith("maven"):
        cmd = [shutil.which("mvn.cmd"), "-B", "-ntp"]
        if args.settings:
            cmd.extend(["-s", args.settings])
        if offline:
            cmd.append("-o")
        return cmd + ["compile"]
    cmd = [shutil.which("gradle.bat"), "--daemon", "--console=plain",
           "--no-build-cache", "--max-workers=4"]
    if args and args.daemon_root:
        # Alternating unrelated projects in one daemon can evict the previous
        # build's plugin classloader, its cached socket and its cleanup pool.
        cmd.extend(["--gradle-user-home", args.daemon_root / arm])
    if offline:
        cmd.append("--offline")
    if arm.endswith("rust"):
        cmd.append(f"-PrustJavac={tmp / 'jdk/bin/javac.exe'}")
    if arm == RETRY_ARM:
        cmd.append("-PrustJavacParallelClean=true")
    return cmd + ["compileJava"]


def edit(work, step, i):
    source = work / "src/main/java/org/apache/commons/lang3"
    if step == "constant":
        file = source / "StringUtils.java"
        old = " " if i == 1 else f"c{i-1}"
        before = f'public static final String SPACE = "{old}";'
        after = f'public static final String SPACE = "c{i}";'
    elif step in ("method", "error", "retry"):
        file = source / "tuple/MutablePair.java"
        before = file.read_text(encoding="utf-8").split("public L getLeft() {", 1)[1].split("\n    }", 1)[0]
        after = '\n        return missingForBenchmark;' if step == "error" else (
            f'\n        if (left == null) throw new IllegalStateException("{step}{i}");'
            '\n        return left;')
    else:
        return
    text = file.read_text(encoding="utf-8")
    prefix = "public L getLeft() {" if file.name == "MutablePair.java" else ""
    if text.count(prefix + before) != 1:
        raise ValueError(f"Unexpected source in {file}")
    file.write_text(text.replace(prefix + before, prefix + after), encoding="utf-8", newline="\n")


def inventory(folder):
    return {f.relative_to(folder): f.stat().st_mtime_ns for f in folder.rglob("*.class")}


def class_hashes(folder):
    return {f.relative_to(folder): hashlib.sha256(f.read_bytes()).digest()
            for f in folder.rglob("*.class")}


def sample(args, tmp, jdk, worker_env, arm, step, i):
    work = tmp / arm
    classes = work / ("target/classes" if arm.startswith("maven") else "build/classes/java/main")
    edit(work, step, i)
    before = inventory(classes)
    verify_rollback = arm == RETRY_ARM and step == "error"
    if verify_rollback:
        last_good = class_hashes(classes)
    logfile = args.output / f"{i}-{step}-{arm}.log"
    cmd = compile_command(args, arm, i > 0 or not args.prepare_online, tmp)
    env = worker_env if arm.endswith("rust") else os.environ
    with logfile.open("wb") as log:
        start = time.perf_counter()
        run = subprocess.run(cmd, cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT)
        seconds = time.perf_counter() - start
    row = dict(arm=arm, step=step, round=i, seconds=seconds, exit_code=run.returncode)
    if arm in ("gradle-rust", RETRY_ARM):
        argfile = work / "build/tmp/compileJava/java-compiler-args.txt"
        output = logfile.read_bytes()
        skipped = b":compileJava UP-TO-DATE" in output
        if arm == RETRY_ARM:
            counts = re.findall(rb"rust-javac direct worker sources=(\d+)", output)
            expected = 0 if step == "noop" else 268 if step in ("initial", "constant") else 2
            if (argfile.exists() or skipped != (step == "noop") or
                    counts != ([] if skipped else [str(expected).encode()])):
                raise RuntimeError(f"Expected {expected} direct worker sources and no argfile. See {logfile}")
            cleaned = re.findall(rb"rust-javac parallel cleanup classes=(\d+)", output)
            if cleaned != ([str(len(before)).encode()] if step == "constant" else []):
                raise RuntimeError(f"Unexpected full rebuild cleanup. See {logfile}")
            row["cleanup_classes"] = int(cleaned[0]) if cleaned else 0
            row["sources"] = 0 if skipped else int(counts[0])
            if not skipped:
                row["reused_connection"] = b"reused=true" in output
        else:
            row["sources"] = 0 if skipped else sum(
                line.strip('"').endswith(".java") for line in argfile.read_text(errors="replace").splitlines())
    if step == "error":
        output = logfile.read_bytes()
        visible = b"missingForBenchmark" in output
        row["identifier_visible_in_build_log"] = visible
        if not run.returncode:
            raise RuntimeError(f"Expected the build to fail. See {logfile}")
        if not visible and arm == "maven-rust" and b"Compilation failure" in output:
            # The Maven plugin can discard non-javac diagnostic formatting.
            # Verify the injected error separately without touching the build outputs.
            sources = sorted((work / "src/main/java").rglob("*.java"))
            argfile = tmp / "verify-error.args"
            argfile.write_text("\n".join(json.dumps(p.as_posix(), ensure_ascii=False)
                                         for p in sources), encoding="utf-8")
            check = subprocess.run([args.rust, "--release", "8", "-proc:none",
                                    "-d", tmp / "error-check", "@" + str(argfile)],
                                   cwd=work, capture_output=True)
            logfile.with_suffix(".direct.log").write_bytes(check.stderr)
            if check.returncode != 1 or b"missingForBenchmark" not in check.stderr:
                raise RuntimeError("Could not confirm the expected error with the Rust CLI")
        elif not visible:
            raise RuntimeError(f"Expected an unresolved identifier. See {logfile}")
        if verify_rollback:
            if not last_good or class_hashes(classes) != last_good:
                raise RuntimeError(f"Incremental failure changed the last good classes. See {logfile}")
            row["previous_classes_preserved"] = len(last_good)
    else:
        if run.returncode:
            raise RuntimeError(f"Compile failed. See {logfile}")
        actual = subprocess.check_output([jdk / "bin/java.exe", "-Xverify:all", "-cp",
                                          classes, "Readback"], cwd=work).decode()
        constant = i if step in ("constant", "retry") else i - 1
        expected = f"c{constant}" if constant > 0 else " "
        cls = read_class(classes / "org/apache/commons/lang3/StringUtils.class")
        field = cls["fields"]["SPACELjava/lang/String;"]
        if cls["version"][0] != 52 or field["attributes"].get("ConstantValue") != expected:
            raise ValueError(f"Wrong release or SPACE ConstantValue in {arm} {step}")
        row["space_constant"] = expected
        expected += "#" + ("null" if i == 0 else f"retry{i}" if step == "retry" else f"method{i}")
        if actual != expected:
            raise ValueError(f"Stale output in {arm} {step}. Got {actual!r}, expected {expected!r}")
        after = inventory(classes)
        row["class_files_written"] = sum(before.get(f) != stamp for f, stamp in after.items())
        if step == "noop" and row["class_files_written"]:
            raise RuntimeError(f"Unexpected writes on no-op. See {logfile}")
    print(arm, i, step, round(seconds, 3), row.get("class_files_written"), flush=True)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Commons Lang Git repository")
    parser.add_argument("output", type=Path, help="New directory for logs and results")
    parser.add_argument("--rust", type=Path, default=Path(__file__).resolve().parents[2] / "target/release/rust-javac.exe")
    parser.add_argument("--settings", type=Path, help="Optional Maven settings.xml")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--prepare-online", action="store_true")
    parser.add_argument("--daemon-root", type=Path,
                        help="Use a separate Gradle user home per arm under this directory")
    parser.add_argument("--gradle-retry", action="store_true",
                        help="Compare Gradle 8.14.3 javac, external Rust and direct worker with failure recovery")
    args = parser.parse_args()
    arms = ["gradle-javac", "gradle-rust", RETRY_ARM] if args.gradle_retry else ARMS
    if args.rounds < 1 or not shutil.which("gradle.bat"):
        parser.error("Require positive rounds and gradle.bat on PATH")
    if not args.gradle_retry and not shutil.which("mvn.cmd"):
        parser.error("Require mvn.cmd on PATH for Maven comparisons")
    args.rust = args.rust.resolve(strict=True)
    if args.settings:
        args.settings = args.settings.resolve(strict=True)
    args.output = args.output.resolve()
    if args.daemon_root:
        args.daemon_root = args.daemon_root.resolve()
    args.output.mkdir(parents=True)
    jdk = Path(os.environ["JAVA_HOME"]).resolve(strict=True)
    os.environ["PATH"] = str(jdk / "bin") + os.pathsep + os.environ["PATH"]
    os.environ.pop("RUST_JAVAC_WORKER", None)
    digest = hashlib.sha256(args.rust.read_bytes()).hexdigest()
    samples = []
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp, server(args.rust, args.output) as env:
        root = Path(tmp)
        setup(args, root, jdk, arms)
        for i in range(args.rounds + 1):
            for step in STEPS if i else ("initial",):
                start = i % len(arms)
                for arm in arms[start:] + arms[:start]:
                    samples.append(sample(args, root, jdk, env, arm, step, i))
    if digest != hashlib.sha256(args.rust.read_bytes()).hexdigest():
        raise ValueError("Compiler changed during measurement")
    summary = {}
    for arm in arms:
        times = {(s["step"], s["round"]): s["seconds"] for s in samples if s["arm"] == arm}
        rounds = range(1, args.rounds + 1)
        summary[arm] = {step: statistics.median(times[step, i] for i in rounds) for step in STEPS}
        summary[arm]["cycle"] = statistics.median(sum(times[step, i] for step in STEPS) for i in rounds)
    result = dict(revision=REVISION, compiler_sha256=digest,
                  runner_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                  warmups=1, rounds=args.rounds, samples=samples, median_seconds=summary)
    if args.gradle_retry:
        result["dedicated_daemons"] = bool(args.daemon_root)
        result["adapter_sha256"] = hashlib.sha256(RETRY_PLUGIN.read_bytes()).hexdigest()
        result["adapter_transport"] = "rust-javac-worker-v1"
        result["parallel_cleanup"] = True
    (args.output / "report.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
