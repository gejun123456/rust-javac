"""Force JVM class verification without initializing or starting the application."""
import argparse
from pathlib import Path

from benchmark_ruoyi import ROOT, attempt
from check_ruoyi_runtime import java8_options


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", type=Path, required=True)
    parser.add_argument("--classes", type=Path, required=True)
    args = parser.parse_args()
    classes = args.classes.resolve()
    output = classes.parent / "verification"
    output.mkdir(exist_ok=True)
    cp = (ROOT / "target/ruoyi-input/classpath.txt").read_text(encoding="utf-8").strip()
    manifest = output / "classes.txt"
    manifest.write_text("\n".join(p.relative_to(classes).with_suffix("").as_posix().replace("/", ".") for p in sorted(classes.rglob("*.class"))) + "\n", encoding="utf-8")
    javac = args.jdk / "bin/javac.exe"
    java = args.jdk / "bin/java.exe"
    compiled = attempt([javac] + java8_options(args.jdk) + ["-encoding", "UTF-8", "-d", output, ROOT / "fixtures/verification/VerifyClasses.java"], output / "javac.log")
    if compiled["status"] != "passed":
        raise RuntimeError((output / "javac.log").read_text(encoding="utf-8", errors="replace"))
    result = attempt([java, "-Xverify:all", "-cp", str(output) + ";" + str(classes) + ";" + cp, "VerifyClasses", manifest], output / "verify.log")
    lines = (output / "verify.log").read_text(encoding="utf-8", errors="replace").splitlines()
    errors = [line for line in lines if line.startswith("VERIFY_ERROR")]
    print("\n".join(errors[:25]).encode("ascii", errors="backslashreplace").decode())
    print(next((line for line in lines if line.startswith("VERIFY_SUMMARY")), result["status"]))
    print("Log: " + str(output / "verify.log").encode("ascii", errors="backslashreplace").decode())
    raise SystemExit(0 if result["status"] == "passed" else 1)


if __name__ == "__main__":
    main()
