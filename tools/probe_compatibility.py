"""Small reproductions of syntax used by the RuoYi application."""
import argparse
import json
from pathlib import Path

from benchmark_ruoyi import ROOT, argfile, attempt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", type=Path, required=True)
    args = parser.parse_args()
    destination = ROOT / "target/compatibility-probes"
    destination.mkdir(parents=True, exist_ok=True)
    sources = sorted((ROOT / "fixtures/compatibility").glob("*.java"))
    cp = (ROOT / "target/ruoyi-input/classpath.txt").read_text(encoding="utf-8").strip()
    output = destination / "javac"
    output.mkdir(exist_ok=True)
    arguments = destination / "javac.args"
    argfile(arguments, sources, cp, output, release=8)
    result = {"javac": attempt([args.jdk / "bin/javac.exe", "@" + str(arguments)],
                                destination / "javac.log")}
    for source in sources:
        manifest = destination / f"{source.stem}.sources.txt"
        manifest.write_text(str(source) + "\n", encoding="utf-8")
        result[source.stem] = attempt(
            [ROOT / "target/release/javac-comparison-driver.exe", "--parse", "--sources", manifest],
            destination / f"{source.stem}.log", timeout=3)
        result[source.stem]["parse_output"] = (destination / f"{source.stem}.log").read_text(encoding="utf-8")
        result[source.stem]["parser_status"] = (
            "rejected" if "PARSE_ERROR\t" in result[source.stem]["parse_output"]
            else "accepted" if result[source.stem]["status"] == "passed"
            else result[source.stem]["status"]
        )
    (destination / "report.json").write_text(json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8")
    print(json.dumps(result, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
