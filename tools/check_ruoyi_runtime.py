"""Compare RuoYi reflection, Spring annotations and pure utilities with javac."""
import argparse
import difflib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def java8_options(jdk):
    release = (jdk / "release").read_text(encoding="utf-8")
    return ["-source", "8", "-target", "8"] if 'JAVA_VERSION="1.8.' in release else ["--release", "8"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--classes", type=Path, required=True)
    args = parser.parse_args()
    output = args.classes.resolve().parent / "smoke"
    output.mkdir(exist_ok=True)
    cp = (ROOT / "target/ruoyi-input/classpath.txt").read_text(encoding="utf-8").strip()
    command = [args.jdk / "bin/javac.exe", "-encoding", "UTF-8", "-proc:none"] + java8_options(args.jdk)
    command += ["-classpath", str(args.reference.resolve()) + ";" + cp, "-d", str(output), str(ROOT / "fixtures/verification/RuoYiSmoke.java")]
    # Windows PowerShell's UTF-8 BOM is not a Java source character.
    result = subprocess.run([str(x) for x in command], capture_output=True, timeout=60)
    (output / "javac.log").write_bytes(result.stdout + result.stderr)
    if result.returncode:
        print(result.stderr.decode("utf-8", errors="backslashreplace"))
        raise SystemExit(1)
    results = {}
    for name, classes in [("javac", args.reference), ("rust", args.classes)]:
        command = [args.jdk / "bin/java.exe", "-Dfile.encoding=UTF-8", "-Xverify:all", "-cp", str(output) + ";" + str(classes.resolve()) + ";" + cp, "RuoYiSmoke"]
        result = subprocess.run([str(x) for x in command], capture_output=True, timeout=60)
        (output / (name + ".stdout")).write_bytes(result.stdout)
        (output / (name + ".stderr")).write_bytes(result.stderr)
        results[name] = {"exit_code": result.returncode, "stdout": result.stdout.decode("utf-8", errors="replace"), "stderr": result.stderr.decode("utf-8", errors="replace")}
    passed = all(value["exit_code"] == 0 for value in results.values()) and results["javac"]["stdout"] == results["rust"]["stdout"]
    diff = "\n".join(difflib.unified_diff(results["javac"]["stdout"].splitlines(), results["rust"]["stdout"].splitlines(), fromfile="javac", tofile="rust"))
    (output / "difference.diff").write_text(diff, encoding="utf-8")
    (output / "report.json").write_text(json.dumps({"passed": passed, "results": results}, ensure_ascii=False, indent=2), encoding="utf-8")
    print("RuoYi smoke:", "passed" if passed else "failed")
    for name, result in results.items():
        print(name, "exit:", result["exit_code"], "lines:", len(result["stdout"].splitlines()))
        if result["stderr"]: print(result["stderr"].encode("ascii", errors="backslashreplace").decode()[:6000])
    print("Report:", str(output / "report.json").encode("ascii", errors="backslashreplace").decode())
    raise SystemExit(0 if passed else 1)


if __name__ == "__main__": main()
