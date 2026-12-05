"""Retain every non-passing case from one completed full upstream inventory."""
import argparse
import collections
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def backlog(report, raw_report, report_sha256):
    options = report.get("options", {})
    cases = report.get("cases", [])
    if (options.get("max_tests") != 0 or any(options.get(key) for key in ("includes", "case_list", "failed_from"))
            or not cases or any(case.get("status") == "not_run" for case in cases)):
        raise ValueError("backlog requires a completed full inventory, not a partial or selected run")
    if len({case["id"] for case in cases}) != len(cases):
        raise ValueError("case IDs must be unique")
    counts = collections.Counter(case["status"] for case in cases)
    if counts != collections.Counter(report["counts"]):
        raise ValueError("reported counts do not match actual case statuses")
    driver = report.get("driver_sha256", "")
    if len(driver) != 64 or any(ch not in "0123456789abcdef" for ch in driver):
        raise ValueError("full inventory must identify its frozen compiler")
    remaining = [{"id": case["id"], "status": case["status"],
                  **({"unsupported_reasons": case["unsupported_reasons"]} if case.get("unsupported_reasons") else {})}
                 for case in cases if case["status"] != "passed"]
    return {"schema": 1, "basis": "one completed full inventory; never a merge of different compilers or policies",
            "raw_report": str(raw_report), "raw_report_sha256": report_sha256,
            "upstream": report["upstream"], "driver_sha256": driver,
            **{key: report[key] for key in ("adapter_sha256", "source_selector_sha256", "stdout_policy_sha256",
                                           "diagnostic_output_policy_sha256") if key in report},
            "counts": dict(counts), "inventory_cases": len(cases), "strictly_passed": counts["passed"],
            "not_strictly_passed": len(remaining), "all_listed_cases_strictly_passed": not remaining,
            "cases": remaining}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--output", type=Path, default=ROOT / "results/openjdk-backlog.json")
    args = parser.parse_args()
    data = args.report.read_bytes()
    try:
        name = args.report.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        name = str(args.report.resolve())
    result = backlog(json.loads(data), name, hashlib.sha256(data).hexdigest())
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, ensure_ascii=True, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({key: result[key] for key in ("inventory_cases", "strictly_passed", "not_strictly_passed",
                                                  "all_listed_cases_strictly_passed")}))


if __name__ == "__main__":
    main()
