"""Check release-specific constant inlining against JDK 21 javac.

Run with Python 3 and JAVA_HOME set to JDK 21, passing the rust-javac executable.
The consumer runs without the JAR, so its output must be a compiled-in value.
"""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile


def build_inputs(root, javac):
    entries = {}
    for level in (8, 11, 17):
        classes = root / str(level)
        classes.mkdir()
        source = classes / "Level.java"
        source.write_text(
            "package example; public final class Level {"
            f" public static final int CURRENT = {level};"
            " }\n",
            encoding="utf-8",
        )
        subprocess.run(
            [javac, "--release", str(level), "-proc:none", "-d", classes, source],
            check=True,
        )
        prefix = "" if level == 8 else f"META-INF/versions/{level}/"
        entries[prefix + "example/Level.class"] = classes / "example/Level.class"

    for flag in ("false", "true"):
        with zipfile.ZipFile(root / f"{flag}.jar", "w", zipfile.ZIP_DEFLATED) as jar:
            jar.writestr(
                "META-INF/MANIFEST.MF",
                f"Manifest-Version: 1.0\r\nMulti-Release: {flag}\r\n\r\n",
            )
            for name, path in entries.items():
                jar.write(path, name)

    (root / "Main.java").write_text(
        "public class Main { public static void main(String[] args) {"
        " System.out.println(example.Level.CURRENT); } }\n",
        encoding="utf-8",
    )


def observe(java, compiler, root, flag, release, tag):
    output = root / f"{tag}-{flag}-{release}"
    output.mkdir()
    subprocess.run(
        [
            compiler, "--release", str(release), "-proc:none", "-implicit:none",
            "-cp", root / f"{flag}.jar", "-d", output, root / "Main.java",
        ],
        check=True,
    )
    return int(subprocess.check_output([java, "-Xverify:all", "-cp", output, "Main"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--jdk", type=Path, default=os.environ.get("JAVA_HOME"))
    args = parser.parse_args()
    if not args.jdk:
        parser.error("Set JAVA_HOME or supply --jdk with a JDK 21 directory.")
    java = args.jdk / "bin" / "java"
    javac = args.jdk / "bin" / "javac"
    compiler = args.compiler.resolve(strict=True)
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        build_inputs(root, javac)
        mismatches = 0
        for flag in ("false", "true"):
            for release in (8, 11, 17, 21):
                expected = min(17, release) if flag == "true" else 8
                oracle = observe(java, javac, root, flag, release, "jdk")
                if oracle != expected:
                    raise RuntimeError(f"Unexpected javac result {oracle}, expected {expected}")
                actual = observe(java, compiler, root, flag, release, "rust")
                print(f"Multi-Release={flag} --release {release} javac={oracle} rust={actual}")
                mismatches += actual != oracle
        return int(mismatches != 0)


if __name__ == "__main__":
    raise SystemExit(main())
