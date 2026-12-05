"""Build the pinned OpenJDK fixture assembler; no test Java is compiled here."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import zipfile

ROOT = Path(__file__).resolve().parents[1]
LOCK_PATH = ROOT / "fixtures/openjdk/asmtools.json"
LOCK = json.loads(LOCK_PATH.read_text(encoding="utf-8"))


def default_destination():
    return ROOT / ".cache/asmtools" / LOCK["commit"]


def jar_metadata(path):
    path = Path(path).resolve()
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    if digest != LOCK["jar_sha256"]:
        raise ValueError(f"asmtools jar does not match pinned SHA-256: {digest}")
    return {"jar": str(path), "jar_sha256": digest, "repository": LOCK["repository"],
            "commit": LOCK["commit"], "version": LOCK["version"],
            "lock_sha256": hashlib.sha256(LOCK_PATH.read_bytes()).hexdigest()}


def build(jdk, destination, source_tree=None):
    jdk, destination = Path(jdk).resolve(), Path(destination).resolve()
    destination.mkdir(parents=True, exist_ok=True)
    jar = destination / "asmtools.jar"
    if jar.is_file(): return jar_metadata(jar)
    checkout = Path(source_tree).resolve() if source_tree else destination / "checkout"
    if not checkout.exists():
        subprocess.run(["git", "clone", "--depth", "1", "--branch", LOCK["tag"], LOCK["repository"], str(checkout)], check=True)
    git = ["git", "-C", str(checkout)]
    for revision, expected in [("HEAD", LOCK["commit"]), ("HEAD^{tree}", LOCK["tree"])]:
        if subprocess.check_output(git + ["rev-parse", revision], text=True).strip() != expected:
            raise ValueError("asmtools source revision does not match the lock")
    if subprocess.check_output(git + ["status", "--porcelain"], text=True).strip():
        raise ValueError("asmtools source checkout is modified")
    version_process = subprocess.run([str(jdk / "bin/javac.exe"), "-version"], capture_output=True, check=True)
    version = (version_process.stdout + version_process.stderr).decode("utf-8").strip()
    if version != LOCK["builder_javac"]:
        raise ValueError(f"reproducible assembler build requires {LOCK['builder_javac']}; found {version}")
    number = 1
    while (destination / f"build-{number}").exists(): number += 1
    work = destination / f"build-{number}"
    source, classes = work / "source", work / "classes"
    source.mkdir(parents=True)
    classes.mkdir()
    archive = work / "source.zip"
    subprocess.run(git + ["archive", "--format=zip", "--output", str(archive), LOCK["commit"]], check=True)
    with zipfile.ZipFile(archive) as contents:
        if any(not (source / name).resolve().is_relative_to(source) for name in contents.namelist()):
            raise ValueError("invalid source archive path")
        contents.extractall(source)
    product = source / "src/org/openjdk/asmtools/util/productinfo.properties"
    text = product.read_text(encoding="utf-8")
    for key, value in LOCK["product_tokens"].items(): text = text.replace("%%" + key + "%%", value)
    product.write_text(text, encoding="utf-8", newline="\n")
    order = lambda path: path.as_posix().casefold()
    inputs = sorted((source / "src").rglob("*.java"), key=order)
    manifest = work / "javac-inputs.txt"
    manifest.write_text("\n".join('"' + path.as_posix() + '"' for path in inputs), encoding="utf-8")
    command = [str(jdk / "bin/javac.exe"), "-J-Duser.language=en", "-J-Duser.country=US", "-encoding", "UTF-8",
               "--release", LOCK["java_release"], "-g", "-proc:none", "-d", str(classes), "@" + str(manifest)]
    compiled = subprocess.run(command, capture_output=True)
    (work / "javac.stdout").write_bytes(compiled.stdout)
    (work / "javac.stderr").write_bytes(compiled.stderr)
    if compiled.returncode: raise ValueError(compiled.stderr.decode("utf-8", errors="replace"))
    for resource in (source / "src").rglob("*"):
        if resource.is_file() and resource.suffix != ".java":
            target = classes / resource.relative_to(source / "src")
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(resource, target)
    shutil.copyfile(source / "LICENSE", classes / "LICENSE")
    manifest_bytes = ("Manifest-Version: 1.0\r\nMain-Class: org.openjdk.asmtools.Main\r\n"
                      "Implementation-Title: Java Assembler Tools\r\nImplementation-Version: 8.0\r\nBuild-Number: 09\r\n\r\n").encode()
    candidate = work / "asmtools.jar"
    with zipfile.ZipFile(candidate, "w", compression=zipfile.ZIP_STORED) as packed:
        entries = [("META-INF/MANIFEST.MF", manifest_bytes)] + [
            (path.relative_to(classes).as_posix(), path.read_bytes())
            for path in sorted(classes.rglob("*"), key=order) if path.is_file()]
        for name, data in entries:
            info = zipfile.ZipInfo(name, tuple(LOCK["archive_date"]))
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            packed.writestr(info, data)
    metadata = jar_metadata(candidate)
    shutil.copyfile(candidate, jar)
    metadata.update(jar_metadata(jar))
    metadata.update(builder_javac=version, command=command, java_sources=len(inputs),
                    classfiles=len(list(classes.rglob("*.class"))),
                    source_archive_sha256=hashlib.sha256(archive.read_bytes()).hexdigest())
    (destination / "build-report.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
    return metadata


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", type=Path, default=Path(os.environ["JAVA_HOME"]) if os.environ.get("JAVA_HOME") else None)
    parser.add_argument("--destination", type=Path, default=default_destination())
    parser.add_argument("--source-tree", type=Path)
    args = parser.parse_args()
    if args.jdk is None: parser.error("--jdk or JAVA_HOME is required")
    print(json.dumps(build(args.jdk, args.destination, args.source_tree), indent=2))


if __name__ == "__main__": main()
