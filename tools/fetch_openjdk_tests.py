"""Fetch an unmodified, pinned OpenJDK javac test tree, preserving its license."""
import argparse
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
LOCK = ROOT / "fixtures/openjdk/upstream.json"


def fetch(destination):
    spec = json.loads(LOCK.read_text(encoding="utf-8"))
    destination = destination.resolve()
    if not destination.exists():
        destination.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "clone", "--filter=blob:none", "--sparse", "--depth", "1", "--branch", spec["tag"], spec["repository"], str(destination)], check=True)
    command = ["git", "-c", "safe.directory=" + destination.as_posix(), "-C", str(destination)]
    revision = subprocess.check_output(command + ["rev-parse", "HEAD"], text=True).strip()
    if revision != spec["commit"]:
        raise RuntimeError(f"Reference revision mismatch: {revision}; expected {spec['commit']}. Existing checkout was not changed.")
    if subprocess.check_output(command + ["status", "--porcelain"], text=True).strip():
        raise RuntimeError("Reference checkout has changes; preserve them and use a new destination.")
    subprocess.run(command + ["sparse-checkout", "set"] + spec["sparse_paths"], check=True)
    if not (destination / "LICENSE").is_file(): raise RuntimeError("Missing upstream LICENSE")
    suite = destination / spec["suite"]
    print(json.dumps({"commit": revision, "suite": str(suite), "java_files": len(list(suite.rglob('*.java')))}, ensure_ascii=True, indent=2))
    return suite


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, default=ROOT / "reference/openjdk-jdk21")
    args = parser.parse_args()
    fetch(args.destination)


if __name__ == "__main__": main()
