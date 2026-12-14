"""Paired full compiles against prepared benchmark_oss_workers.py inputs."""
import argparse
from contextlib import ExitStack
from pathlib import Path
import hashlib
import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "benchmarks/build-tools")]
from benchmark_oss_workers import quote
from measure_edits import server


PROJECTS = {"commons-lang": "ArrayUtils.java", "guava": "Maps.java",
            "jackson-databind": "ObjectMapper.java", "spring-core": None,
            "spring-boot-core": None}


def digest(file):
    return hashlib.sha256(Path(file).read_bytes()).hexdigest()


def profile(text, focus):
    data = {}
    for line in text.splitlines():
        if focus and line.startswith("DETAIL\t"):
            _, owner, *times = line.split("\t")
            if owner.rsplit("/", 1)[-1] + ".java" == focus:
                for item in times:
                    name, value = item.split("=")
                    data[name + "_focus"] = float(value)
        if not line.startswith("PROFILE\t"):
            continue
        _, key, value, *rest = line.split("\t")
        if key in ("catalog_parse", "lower", "register_finalize_constants", "validate_codegen_write", "total"):
            data[key] = float(value)
        for item in rest:
            if item.startswith("cpu_sum="):
                data[key + "_unit_sum"] = float(item.split("=")[1])
            if focus and item.startswith("top3="):
                hit = re.search(r'"([\d.]+)ms:' + re.escape(focus) + '"', item)
                if hit:
                    data[key + "_focus"] = float(hit.group(1))
    return data


def run(project, binaries, folder, mode, rounds):
    folder.mkdir()
    flags = ["--release", str(project["release"]), "-proc:none", "-implicit:none",
             "-sourcepath", "", "-encoding", "UTF-8", "-g:source,lines"]
    if project["parameters"]:
        flags.append("-parameters")
    flags += ["-cp", os.pathsep.join(project["classpath"])]
    samples = {arm: [] for arm in binaries}
    inventory = None
    with ExitStack() as stack:
        environments = {}
        for arm, exe in binaries.items():
            work = folder / arm
            work.mkdir()
            environments[arm] = stack.enter_context(server(exe, work)) if mode == "worker" else os.environ
        for i in range(rounds + 1):
            order = list(binaries)
            if i % 2:
                order.reverse()
            for arm in order:
                work = folder / arm
                with tempfile.TemporaryDirectory(dir=work) as tmp:
                    args = flags + ["-d", tmp, *project["sources"]]
                    argfile = work / "compile.args"
                    argfile.write_text("\n".join(map(quote, args)), encoding="utf-8")
                    start = time.perf_counter_ns()
                    result = subprocess.run([binaries[arm], "@" + str(argfile)], env=environments[arm],
                                            capture_output=True, timeout=180, check=True)
                    wall = (time.perf_counter_ns() - start) / 1e6
                    if mode == "cold":
                        (work / f"{i}.log").write_bytes(result.stderr)
                    files = {path.relative_to(tmp) for path in Path(tmp).rglob("*.class")}
                    if not files or (inventory is not None and files != inventory):
                        raise ValueError("Class inventory changed")
                    inventory = files
                    samples[arm].append(dict(round=i, wall=round(wall, 3)))
    summary = {}
    for arm, rows in samples.items():
        work = folder / arm
        if mode == "worker":
            log_text = (work / "worker.log").read_text(encoding="utf-8")
            logs = re.findall(r"(?s).*?PROFILE\ttotal\t[0-9.]+\n", log_text)
        else:
            logs = [(work / f"{i}.log").read_text(encoding="utf-8") for i in range(rounds + 1)]
        for row, log in zip(rows, logs, strict=True):
            row.update(profile(log, PROJECTS[project["name"]]))
            if "total" not in row:
                raise ValueError("Incomplete profile")
        measured = rows[1:]
        summary[arm] = {key: round(statistics.median(r[key] for r in measured if key in r), 3)
                        for key in sorted(set().union(*measured) - {"round"})}
    print(project["name"], mode, summary, flush=True)
    return dict(class_files=len(inventory), samples=samples, median_ms=summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("inventory", "before", "after", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    args.output.mkdir(parents=True)
    os.environ.pop("RUST_JAVAC_WORKER", None)
    os.environ["RUSTY_JAVAC_PROFILE"] = "1"
    binaries = dict(before=args.before.resolve(), after=args.after.resolve())
    hashes = {arm: digest(exe) for arm, exe in binaries.items()}
    report = dict(compiler_sha256=hashes, warmups=1, rounds=args.rounds, projects={},
                  protocol="Alternating full builds into empty directories, fresh CLI or same CLI with a per-project resident worker, RUSTY_JAVAC_PROFILE=1. Times in ms. Round zero excluded. Unit sums add elapsed times across files, not CPU utilization. Focus values only present when the named file appears in the stage's top three.")
    inventory = json.loads(args.inventory.read_text(encoding="utf-8"))["projects"]
    for name, focus in PROJECTS.items():
        project = next(p for p in inventory if p["name"] == name)
        if any(digest(k) != v for k, v in project["source_sha256"].items()):
            raise ValueError("Source digest changed")
        row = dict(sources=len(project["sources"]), release=project["release"], focus=focus)
        report["projects"][name] = row
        for mode in ("worker", "cold"):
            row[mode] = run(project, binaries, args.output / (name + "-" + mode), mode, args.rounds)
    if hashes != {arm: digest(exe) for arm, exe in binaries.items()}:
        raise ValueError("Binary changed")
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
