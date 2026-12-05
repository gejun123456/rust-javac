"""Compare the pinned Rusty-JavaC reference with javac; never time failed output."""

import argparse
import ctypes
from ctypes import wintypes
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
REVISION = "877c5dec9ad037ff49786c19e8cb93d99240afc0"


def reference_git(*arguments):
    checkout = ROOT / "reference/Rusty-JavaC"
    return run(["git", "-c", f"safe.directory={checkout.as_posix()}", "-C", checkout, *arguments])


def run(command, timeout=120):
    result = subprocess.run(
        [str(arg) for arg in command], capture_output=True, timeout=timeout
    )
    if result.returncode:
        raise RuntimeError(
            f"Command failed ({result.returncode}): {command}\n"
            + result.stdout.decode("utf-8", errors="replace")
            + result.stderr.decode("utf-8", errors="replace")
        )
    return result.stdout.decode("utf-8", errors="replace").strip()


class MemoryCounters(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        *[(name, ctypes.c_size_t) for name in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
            "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
            "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
        )],
    ]


def measure(command):
    # Retain a Windows process handle so the OS peak can be read after exit.
    started = time.perf_counter_ns()
    process = subprocess.Popen([str(arg) for arg in command], stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE)
    handle = None
    if os.name == "nt":
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel.OpenProcess.restype = wintypes.HANDLE
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        handle = kernel.OpenProcess(0x0400 | 0x0010, False, process.pid)
    try:
        try:
            stdout, stderr = process.communicate(timeout=120)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate()
            raise
        elapsed = (time.perf_counter_ns() - started) / 1_000_000
        if process.returncode:
            raise RuntimeError(f"Compilation failed: {command}\n"
                               + (stdout + stderr).decode("utf-8", errors="replace"))
        peak = None
        if handle:
            psapi = ctypes.WinDLL("psapi", use_last_error=True)
            psapi.GetProcessMemoryInfo.argtypes = [
                wintypes.HANDLE, ctypes.POINTER(MemoryCounters), wintypes.DWORD
            ]
            psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
            counters = MemoryCounters()
            counters.cb = ctypes.sizeof(counters)
            if psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
                peak = counters.PeakWorkingSetSize / (1024 * 1024)
        return {"elapsed_ms": elapsed, "peak_working_set_mib": peak}
    finally:
        if handle:
            kernel.CloseHandle(handle)


def generate(directory, count):
    directory.mkdir(parents=True)
    sources, expectations = [], {}
    for index in range(count):
        name = f"Bench{index:04d}"
        statements = "\n".join(
            f"        sum = sum + ({index} + {j}) * 3 % 17;" for j in range(32)
        )
        source = (
            f"public class {name} {{\n"
            "    public static void main(String[] args) {\n"
            "        int sum = 0;\n"
            f"{statements}\n"
            "        int i = 0;\n"
            "        while (i < 20) {\n"
            "            if (i % 2 == 0) { sum = sum + i; }\n"
            "            else { sum = sum - i; }\n"
            "            i = i + 1;\n"
            "        }\n"
            "        System.out.println(sum);\n"
            "    }\n"
            "}\n"
        )
        path = directory / f"{name}.java"
        path.write_text(source, encoding="utf-8")
        sources.append(path)
        expectations[name] = str(sum((index + j) * 3 % 17 for j in range(32)) - 10)
    digest = hashlib.sha256()
    for source in sources:
        digest.update(source.read_bytes())
    return sources, expectations, digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", required=True, type=Path, help="JDK 21 home")
    parser.add_argument("--rust-exe", type=Path, default=ROOT / "reference/Rusty-JavaC/target/release/examples/compiler-example.exe")
    parser.add_argument("--counts", nargs="+", type=int, default=[1, 20, 100])
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    if args.runs < 1 or any(n < 1 for n in args.counts):
        parser.error("runs and file counts must be positive")
    jdk = args.jdk.resolve()
    java = jdk / "bin/java.exe"
    javac = jdk / "bin/javac.exe"
    rust = args.rust_exe.resolve()
    actual_revision = reference_git("rev-parse", "HEAD")
    if actual_revision != REVISION:
        raise RuntimeError(f"Reference revision changed: {actual_revision}; expected {REVISION}")
    if reference_git("status", "--porcelain"):
        raise RuntimeError("Reference checkout must be unmodified")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    destination = ROOT / "target/benchmarks" / stamp
    destination.mkdir(parents=True)
    report = {
        "upstream": "https://github.com/Eatgrapes/Rusty-JavaC",
        "revision": actual_revision,
        "rust_binary_sha256": hashlib.sha256(rust.read_bytes()).hexdigest(),
        "platform": platform.platform(),
        "cpu": platform.processor(),
        "javac": run([javac, "-version"]),
        "jdk_release": (jdk / "release").read_text(encoding="utf-8"),
        "utc": stamp,
        "method": "Fresh compiler process per invocation, warm filesystem cache, one discarded warmup per compiler per case, alternating order. No Cargo/build/validation time. No incremental mode. OS peak working set on Windows (single process, includes JVM).",
        "scope": "Independent classes with int arithmetic, local variables, if/else, while, and println. End-to-end latency including compiler/JVM startup. Not a full-Java or warmed-JVM throughput comparison.",
        "cases": [],
    }
    for count in args.counts:
        directory = destination / f"files-{count}"
        sources, expected, digest = generate(directory / "src", count)
        samples = {"rusty-javac": [], "javac": []}
        commands = {}
        validation_outputs = {}
        for compiler in samples:
            output = directory / compiler / "warmup"
            output.mkdir(parents=True)
            command = ([rust, "--output-dir", output, *sources] if compiler == "rusty-javac"
                       else [javac, "-encoding", "UTF-8", "-proc:none", "-g", "--release", "21", "-d", output, *sources])
            commands[compiler] = command
            run(command)
            # Check every generated class, with JVM verification and an independent oracle.
            for name, value in expected.items():
                actual = run([java, "-Xverify:all", "-cp", output, name])
                if actual != value:
                    raise RuntimeError(f"{compiler}: {name}: expected {value!r}, got {actual!r}")
            validation_outputs[compiler] = len(expected)
        for iteration in range(args.runs):
            order = ["rusty-javac", "javac"] if iteration % 2 == 0 else ["javac", "rusty-javac"]
            for compiler in order:
                output = directory / compiler / f"run-{iteration}"
                output.mkdir(parents=True)
                command = list(commands[compiler])
                command[command.index("--output-dir" if compiler == "rusty-javac" else "-d") + 1] = output
                sample = measure(command)
                # Validate the artifacts from each timed invocation outside the timer, too.
                for name in expected:
                    artifact = output / f"{name}.class"
                    if artifact.read_bytes() != (directory / compiler / "warmup" / artifact.name).read_bytes():
                        raise RuntimeError(f"Non-deterministic or stale artifact: {artifact}")
                samples[compiler].append(sample)
        medians = {compiler: statistics.median(s["elapsed_ms"] for s in values)
                   for compiler, values in samples.items()}
        memory = {compiler: statistics.median(peaks) if (peaks := [s["peak_working_set_mib"] for s in values if s["peak_working_set_mib"] is not None]) else None
                  for compiler, values in samples.items()}
        case = {"files": count, "source_bytes": sum(p.stat().st_size for p in sources),
                "source_sha256": digest, "verified_classes_per_compiler": validation_outputs,
                "commands": {k: [str(v) for v in command] for k, command in commands.items()},
                "samples": samples, "median_ms": medians, "median_peak_working_set_mib": memory,
                "latency_ratio_javac_over_rust": medians["javac"] / medians["rusty-javac"]}
        report["cases"].append(case)
        (destination / "report.json").write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"{count:3d} files: Rust {medians['rusty-javac']:.1f} ms; javac {medians['javac']:.1f} ms; ratio {case['latency_ratio_javac_over_rust']:.2f}x", flush=True)
    print(f"Report: {destination / 'report.json'}", flush=True)


if __name__ == "__main__":
    main()
