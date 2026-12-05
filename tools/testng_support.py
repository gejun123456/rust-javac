"""Source roles and execution evidence for the reviewed original TestNG family."""
import collections
import hashlib
import json
from pathlib import Path
import re
from urllib.parse import unquote, urlparse

ROOT = Path(__file__).resolve().parents[1]
POLICY_PATH = ROOT / "fixtures/openjdk/testng-runtime-family.json"
POLICY_BYTES = POLICY_PATH.read_bytes()
POLICY = json.loads(POLICY_BYTES)


def source_roles(case, suite, sources, without_comments, api_pattern):
    policy = POLICY["cases"].get(case["id"])
    if not policy or case.get("source_sha256") != policy["source_sha256"]: return None
    if not case.get("actions") or any(action["kind"] not in {"compile", "run"}
            or action["kind"] == "run" and action.get("engine") != "testng" for action in case["actions"]): return None
    suite = Path(suite).resolve()
    expected = {(suite / name).resolve(): digest for name, digest in policy["target_sources"].items()}
    if any(not path.is_relative_to(suite) for path in expected): return None
    if not {Path(path).resolve() for path in sources}.issubset(expected): return None
    roles = []
    for path, digest in sorted(expected.items()):
        raw = path.read_bytes()
        if hashlib.sha256(raw).hexdigest() != digest: return None
        text = raw.decode("utf-8")
        code = without_comments(text)
        # Preserve the existing compiler/process guard. Only real TestNG
        # framework references are permitted in this reviewed target family.
        escapes = re.findall(r"\\u+([0-9a-fA-F]{4})", text)
        if any(int(value, 16) in {10, 13, 34, 39, 42, 47, 92} for value in escapes) or re.search(r"\\u+[0-9a-fA-F]{4}", code): return None
        if any(not match.group().startswith("org.testng") for match in api_pattern.finditer(code)): return None
        roles.append({"source": str(path), "source_sha256": digest, "role": "target_java_source"})
    return {"schema": 1, "family": POLICY["family"], "policy_sha256": hashlib.sha256(POLICY_BYTES).hexdigest(),
            "sources": roles, "runtime_engine": "byte-locked official TestNG"}


def file_origin(uri):
    parsed = urlparse(uri)
    if parsed.scheme != "file" or parsed.netloc: raise ValueError("non-file TestNG code origin")
    value = unquote(parsed.path)
    if re.match(r"^/[A-Za-z]:/", value): value = value[1:]
    return Path(value).resolve()


def execution_evidence(path, target_output, framework):
    report = json.loads(Path(path).read_text(encoding="utf-8"))
    if report.get("schema") != 1 or report.get("engine") != "TestNG": raise ValueError("invalid TestNG execution evidence")
    if file_origin(report["targetOrigin"]) != Path(target_output).resolve(): raise ValueError("TestNG target did not come from its compiler output")
    testng = next(item for item in framework["artifacts"] if item["artifact"] == "testng" and item["runtime"])
    if file_origin(report["engineOrigin"]) != Path(testng["path"]).resolve(): raise ValueError("TestNG engine did not come from locked framework")
    tests, configurations = report["tests"], report["configurations"]
    if not isinstance(tests, list) or not isinstance(configurations, list): raise ValueError("invalid TestNG result lists")
    report["counts"] = dict(collections.Counter(item["status"] for item in tests))
    report["configuration_counts"] = dict(collections.Counter(item["status"] for item in configurations))
    report["complete_success"] = bool(tests) and report["engineStatus"] == 0 and all(
        item["status"] == "passed" for item in tests + configurations)
    report["execution_identities"] = sorted(item["id"] for item in tests)
    return report
