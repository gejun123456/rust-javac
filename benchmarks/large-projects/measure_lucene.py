"""Measure fresh compiler processes on the complete Lucene Core 9.12.0 source module."""

import argparse
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter_ns


def digest(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def source_digest(root, sources):
    manifest = "".join(f"{digest(p)}  {p.relative_to(root).as_posix()}\n" for p in sources)
    return hashlib.sha256(manifest.encode("utf-8")).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True, help="lucene/core/src/java")
    parser.add_argument("--jdk", type=Path, required=True, help="JDK 21 home")
    parser.add_argument("--rust", type=Path, required=True, help="Release compiler executable")
    parser.add_argument("--output", type=Path, required=True, help="New JSON results file")
    opts = parser.parse_args()
    root = opts.source.resolve()
    sources = sorted(root.rglob("*.java"), key=lambda p: p.as_posix())
    if len(sources) != 1122 or root / "module-info.java" not in sources:
        parser.error("Expected the 1,122 Lucene Core 9.12.0 sources including module-info.java")
    if opts.output.exists():
        parser.error("Use a new output file")
    opts.output.parent.mkdir(parents=True, exist_ok=True)
    jdk = opts.jdk.resolve()
    suffix = ".exe" if os.name == "nt" else ""
    java = jdk / "bin" / ("java" + suffix)
    tools = {"javac": jdk / "bin" / ("javac" + suffix), "rust": opts.rust.resolve()}
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("RUST_JAVAC_", "RUSTY_JAVAC_"))
           and k not in ("JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS", "CLASSPATH")}
    env["JAVA_HOME"] = str(jdk)
    flags = ["--release", "11", "-proc:none", "-implicit:none", "-encoding", "UTF-8", "-g:source,lines"]
    version = subprocess.check_output([tools["javac"], "-version"], env=env, text=True).strip()
    if not version.startswith("javac 21"):
        parser.error("JDK 21 is required for this comparison")
    report = {
        "workload": "Lucene Core 9.12.0, one source module",
        "javac": version, "flags": flags, "sources": len(sources),
        "source_manifest_sha256": source_digest(root, sources),
        "compiler_sha256": {k: digest(p) for k, p in tools.items()},
        "protocol": "Fresh processes, empty outputs, one preparation round and six measured rounds with alternating order. Timing includes process startup and class output. Inventory and runtime checks follow each timed compile.",
        "rounds": [],
    }
    smoke = Path(__file__).resolve().parent / "checks/LuceneSmoke.java"
    inventory = None
    with TemporaryDirectory(dir=opts.output.resolve().parent) as work:
        work = Path(work)
        helpers = work / "helpers"
        for number in range(7):
            order = list(tools) if number % 2 == 0 else list(reversed(tools))
            row = {"measured": number > 0, "order": order, "seconds": {}}
            for name in order:
                with TemporaryDirectory(dir=work) as fresh:
                    classes = Path(fresh)
                    args = work / "sources.args"
                    values = [*flags, "-d", classes.as_posix(), *(p.as_posix() for p in sources)]
                    args.write_text("".join(f'"{v}"\n' for v in values), encoding="utf-8")
                    command = [tools[name], "@" + str(args)]
                    start = perf_counter_ns()
                    subprocess.run(command, check=True, cwd=work, env=env, timeout=300)
                    row["seconds"][name] = (perf_counter_ns() - start) / 1e9
                    seen = {p.relative_to(classes) for p in classes.rglob("*.class")}
                    if inventory is None:
                        inventory = seen
                        subprocess.run([tools["javac"], "--release", "11", "-proc:none", "-cp",
                                        classes, "-d", helpers, smoke], env=env, check=True)
                    if len(seen) != 2465 or seen != inventory:
                        raise RuntimeError(f"{name} produced a different class inventory")
                    output = subprocess.check_output(
                        [java, "-Xverify:all", "--module-path", classes, "--add-modules",
                         "org.apache.lucene.core", "-cp", helpers, "LuceneSmoke"],
                        text=True, env=env, timeout=90)
                    if output.strip() != "documents=3 alpha=2":
                        raise RuntimeError(f"{name} produced a different search result")
            report["rounds"].append(row)
            print(number, row["seconds"], flush=True)
    if any(digest(p) != report["compiler_sha256"][k] for k, p in tools.items()):
        raise RuntimeError("Compiler changed during the run")
    if source_digest(root, sorted(root.rglob("*.java"), key=lambda p: p.as_posix())) != report["source_manifest_sha256"]:
        raise RuntimeError("Sources changed during the run")
    seconds = {k: median(r["seconds"][k] for r in report["rounds"] if r["measured"]) for k in tools}
    report["median_seconds"] = seconds
    report["time_reduction_percent"] = 100 * (1 - seconds["rust"] / seconds["javac"])
    report["verified_inventory_per_run"] = len(inventory)
    report["search_result_per_run"] = "documents=3 alpha=2"
    with opts.output.open("x", encoding="utf-8") as file:
        json.dump(report, file, indent=2)
        file.write("\n")


if __name__ == "__main__":
    main()
