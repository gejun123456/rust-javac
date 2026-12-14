"""Compare javac and resident rust-javac on pinned Windows packaging workloads."""

import argparse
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
from xml.sax.saxutils import escape
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from compare_classfiles import read_class

RUOYI = "e405becf9ad082f66db63433d04988d6e27fe636"
SPRING = "6214eae8bd02c2ed7ab382bb8d16a9cc6de49522"
MODULES = ("spring-jcl", "spring-core", "spring-beans", "spring-aop",
           "spring-expression", "spring-context")
CONTROLLER = "com/ruoyi/web/controller/system/SysIndexController"
NUMBER_UTILS = "org/springframework/util/NumberUtils"
MARKER = "BUILD_BENCHMARK_MARKER"


def configure_maven(project, compiler):
    pom = project / "pom.xml"
    text = pom.read_text(encoding="utf-8")
    plugin = text.index("<artifactId>maven-compiler-plugin</artifactId>")
    pos = text.index("</configuration>", plugin)
    options = "<proc>none</proc>"
    if compiler:
        options += f"<fork>true</fork><executable>{escape(compiler.as_posix())}</executable>"
    pom.write_text(text[:pos] + options + text[pos:], encoding="utf-8")


def prepare(args, work, jdk):
    # Use committed files only. Neither tool ever runs in the input checkout.
    maven = args.project == "ruoyi"
    revision = RUOYI if maven else SPRING
    archive = work / "project.zip"
    subprocess.run(["git", "-C", args.source, "archive", "--format=zip",
                    "--output", archive, revision], check=True)
    with zipfile.ZipFile(archive) as source:
        for arm in ("javac", "rust"):
            source.extractall(work / arm)
            if maven:
                configure_maven(work / arm, args.rust if arm == "rust" else None)
    if not maven:
        private = work / "jdk"
        shutil.copytree(jdk, private)
        shutil.copyfile(args.rust, private / "bin/javac.exe")
    return revision


def command(args, work, arm, clean, offline, jdk):
    if args.project == "ruoyi":
        cmd = [shutil.which("mvn.cmd"), "-B", "-ntp", "-DskipTests"]
        if args.settings:
            cmd.extend(["-s", args.settings])
        if offline:
            cmd.append("-o")
        if clean:
            cmd.append("clean")
        return cmd + ["package"]
    six = args.project == "spring-six"
    init = HERE.parent / "large-projects/spring.init.gradle" if six else HERE / "spring-framework.init.gradle"
    cmd = [work / arm / "gradlew.bat", "--console=plain", "--no-scan",
           "--no-build-cache", "--max-workers=4", "-I", init,
           f"-Dbench.compiler={arm}", f"-Dbench.rustHome={work / 'jdk'}"]
    if args.jdk17:
        cmd.extend(["-Dorg.gradle.java.installations.auto-download=false",
                    f"-Dorg.gradle.java.installations.paths={jdk},{args.jdk17}"])
    if offline:
        cmd.append("--offline")
    if clean:
        cmd.extend(f":{name}:clean" for name in (MODULES if six else ("spring-core", "spring-jcl")))
    return cmd + [f":{name}:jar" for name in (MODULES if six else ("spring-core",))]


def edit(project, maven, value):
    rel = ("ruoyi-admin/src/main/java/" + CONTROLLER if maven else
           "spring-core/src/main/java/" + NUMBER_UTILS)
    source = project / (rel + ".java")
    text = source.read_bytes().decode("utf-8")
    field = f"private static final int {MARKER} = {value};"
    if MARKER in text:
        text, count = re.subn(rf"private static final int {MARKER} = \d+;", field, text)
        if count != 1:
            raise ValueError("Expected exactly one benchmark field")
    else:
        decl = re.search(rf"public (?:abstract )?class {source.stem}\b[^{{]*\{{", text)
        if not decl:
            raise ValueError(f"Missing declaration in {source}")
        text = text[:decl.end()] + "\n    " + field + "\n" + text[decl.end():]
    source.write_bytes(text.encode("utf-8"))


def check_jar(project, workload, value):
    if workload == "ruoyi":
        jar = project / "ruoyi-admin/target/ruoyi-admin.jar"
        entry = "BOOT-INF/classes/" + CONTROLLER + ".class"
        major = 52
    else:
        # :spring-core:jar consumes the JCL classes without building a JCL JAR.
        modules = MODULES if workload == "spring-six" else ("spring-core",)
        for name in modules:
            path = project / name / f"build/libs/{name}-6.2.19.jar"
            if not path.is_file():
                raise FileNotFoundError(path)
        jar = project / "spring-core/build/libs/spring-core-6.2.19.jar"
        entry = NUMBER_UTILS + ".class"
        major = 61
    with zipfile.ZipFile(jar) as packaged:
        data = packaged.read(entry)
    cls = read_class(data)
    if cls["version"][0] != major:
        raise ValueError(f"Wrong class version in {jar}")
    field = cls["fields"].get(MARKER + "I")
    expected = (3, f"{value:08x}") if value is not None else None
    if (field["attributes"].get("ConstantValue") if field else None) != expected:
        raise ValueError(f"Stale or missing benchmark field in {jar}")
    return hashlib.sha256(data).hexdigest()


def run(args, work, jdk, worker):
    line = worker.stdout.readline().decode("ascii").strip()
    key = "RUST_JAVAC_WORKER"
    if not line.startswith(key + "="):
        raise RuntimeError("Worker did not start. See worker.log.")
    endpoint = line.split("=", 1)[1]
    samples = []
    arms = ["javac", "rust"]
    six = args.project == "spring-six"
    warmups = 2 if six else 1
    scenarios = ["clean"] if six else ["clean", "edit", "noop"]
    marker = None
    for scenario in scenarios:
        rounds = min(args.rounds, 3) if scenario == "noop" else args.rounds
        for i in range(-warmups if scenario == "clean" else 0, rounds):
            if scenario == "edit":
                marker = 1_000_001 + i
            for arm in (arms if i % 2 == 0 else reversed(arms)):
                project = work / arm
                if scenario == "edit":
                    edit(project, args.project == "ruoyi", marker)
                env = os.environ.copy()
                if arm == "rust":
                    env[key] = endpoint
                offline = i >= 0 or not args.prepare_online
                cmd = command(args, work, arm, scenario == "clean", offline, jdk)
                log = args.output / f"{arm}-{scenario}-{i}.log"
                with log.open("wb") as capture:
                    start = time.perf_counter()
                    result = subprocess.run(cmd, cwd=project, env=env, stdout=capture,
                                            stderr=subprocess.STDOUT)
                    seconds = time.perf_counter() - start
                if result.returncode:
                    raise RuntimeError(f"Build failed. See {log}")
                digest = check_jar(project, args.project, marker)
                row = dict(arm=arm, scenario=scenario, measured=i >= 0,
                           seconds=seconds, class_sha256=digest)
                if args.project == "ruoyi":
                    row["maven_java_sources_per_invocation"] = [
                        int(n) for n in re.findall(r"Compiling (\d+) source files? to ",
                                                  log.read_text(errors="replace"))]
                elif arm == "rust":
                    # A skipped task leaves the previous invocation's argfile on disk.
                    task = re.search(r"^> Task :spring-core:compileJava(.*)$",
                                     log.read_text(errors="replace"), re.M)
                    argfile = project / "spring-core/build/tmp/compileJava/java-compiler-args.txt"
                    if task and "UP-TO-DATE" in task[1]:
                        row["spring_core_rust_sources"] = 0
                    elif task and argfile.is_file():
                        inputs = [Path(line.strip('"')).name
                                  for line in argfile.read_text(errors="replace").splitlines()
                                  if line.strip('"').endswith(".java")]
                        row["spring_core_rust_sources"] = len(inputs)
                        if len(inputs) <= 12:
                            row["source_names"] = sorted(inputs)
                print(f"{scenario} {i} {arm} {seconds:.3f} s", flush=True)
                samples.append(row)
            if scenario == "clean" and samples[-1]["class_sha256"] == samples[-2]["class_sha256"]:
                raise RuntimeError("Identical probe classes. Check compiler selection.")
    summary = {}
    for scenario in scenarios:
        medians = {arm: statistics.median(s["seconds"] for s in samples
                   if s["arm"] == arm and s["scenario"] == scenario and s["measured"])
                   for arm in arms}
        medians["reduction_percent"] = 100 * (1 - medians["rust"] / medians["javac"])
        summary[scenario] = medians
    subprocess.run([args.rust, "--worker-stop"], timeout=15, check=True,
                   env={**os.environ, key: endpoint})
    worker.wait(timeout=15)
    return dict(samples=samples, median_seconds=summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", choices=["ruoyi", "spring-core", "spring-six"])
    parser.add_argument("source", type=Path, help="Local Git checkout containing the pinned revision")
    parser.add_argument("output", type=Path, help="New directory for logs and results")
    parser.add_argument("--rounds", type=int, default=5, help="Measured rounds per scenario (noop capped at 3)")
    parser.add_argument("--rust", type=Path, default=ROOT / "target/release/rust-javac.exe")
    parser.add_argument("--settings", type=Path, help="Maven settings.xml")
    parser.add_argument("--jdk17", type=Path, help="Optional Gradle Java 17 toolchain")
    parser.add_argument("--prepare-online", action="store_true", help="Allow online dependency resolution in warmups")
    args = parser.parse_args()
    if os.name != "nt" or args.rounds < 1 or not os.environ.get("JAVA_HOME"):
        parser.error("Use Windows, positive --rounds and JAVA_HOME pointing to Zulu JDK 21.")
    if args.project == "ruoyi" and not shutil.which("mvn.cmd"):
        parser.error("Add Maven 3.9.12 to PATH.")
    args.rust = args.rust.resolve(strict=True)
    if args.settings:
        args.settings = args.settings.resolve(strict=True)
    if args.jdk17:
        args.jdk17 = args.jdk17.resolve(strict=True)
    jdk = Path(os.environ["JAVA_HOME"]).resolve(strict=True)
    release = (jdk / "release").read_text(encoding="utf-8")
    version = re.search(r'^JAVA_VERSION="(21(?:\.\d+)*)"', release, re.M)
    if not version:
        parser.error("JAVA_HOME must select JDK 21.")
    os.environ["PATH"] = str(jdk / "bin") + os.pathsep + os.environ["PATH"]
    os.environ.pop("RUST_JAVAC_WORKER", None)
    compiler_digest = hashlib.sha256(args.rust.read_bytes()).hexdigest()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        work = Path(tmp)
        revision = prepare(args, work, jdk)
        with (args.output / "worker.log").open("wb") as log:
            worker = subprocess.Popen([args.rust, "--worker"], stdout=subprocess.PIPE, stderr=log)
            try:
                report = run(args, work, jdk, worker)
            finally:
                if worker.poll() is None:
                    worker.terminate()
                worker.wait()
    if compiler_digest != hashlib.sha256(args.rust.read_bytes()).hexdigest():
        raise RuntimeError("Compiler changed during measurement")
    report.update(project=args.project, revision=revision, java=version[1],
                  compiler_sha256=compiler_digest)
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report["median_seconds"], indent=2))


if __name__ == "__main__":
    main()
