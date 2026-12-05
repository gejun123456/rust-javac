"""Fetch the byte-locked, unmodified TestNG runtime; never compile test sources."""
import argparse
import hashlib
import json
from pathlib import Path
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
LOCK_PATH = ROOT / "fixtures/openjdk/testng.json"
LOCK = json.loads(LOCK_PATH.read_text(encoding="utf-8"))


def default_destination():
    return ROOT / ".cache/testng" / LOCK["version"]


def checked_bytes(path, artifact):
    contents = path.read_bytes()
    if len(contents) != artifact["size"] or hashlib.sha256(contents).hexdigest() != artifact["sha256"]:
        raise ValueError(f"TestNG framework input does not match lock: {artifact['file']}")
    return contents


def framework_metadata(directory):
    directory = Path(directory).resolve()
    artifacts = []
    for artifact in LOCK["artifacts"]:
        path = directory / artifact["file"]
        checked_bytes(path, artifact)
        artifacts.append(dict(artifact, path=str(path)))
    return {"version": LOCK["version"], "lock_sha256": hashlib.sha256(LOCK_PATH.read_bytes()).hexdigest(),
            "artifacts": artifacts, "jars": [item["path"] for item in artifacts if item["runtime"]]}


def fetch(directory):
    directory = Path(directory).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    for artifact in LOCK["artifacts"]:
        path = directory / artifact["file"]
        if path.is_file():
            checked_bytes(path, artifact)
            continue
        with urllib.request.urlopen(artifact["url"], timeout=30) as response:
            contents = response.read()
        temporary = path.with_name(path.name + ".download")
        temporary.write_bytes(contents)
        checked_bytes(temporary, artifact)
        temporary.replace(path)
    return framework_metadata(directory)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, default=default_destination())
    args = parser.parse_args()
    print(json.dumps(fetch(args.destination), indent=2))


if __name__ == "__main__":
    main()
