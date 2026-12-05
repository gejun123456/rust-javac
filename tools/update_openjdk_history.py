"""Record versioned OpenJDK observations and regenerate the failure selection.

Counts combine the last observation of each case across compiler versions; they
are never presented as the pass rate of a single current compiler binary.
"""
import argparse
import collections
import hashlib
import json
from pathlib import Path

from render_openjdk_report import failure_kind

ROOT = Path(__file__).resolve().parents[1]
FAILURES = {"failed", "crashed", "timeout", "adapter_error"}


def update(history, reports):
    cases = history.setdefault("cases", {})
    retired = history.setdefault("retired_cases", {})
    runs = {run["raw_report"]: run for run in history.get("runs", [])}
    history["warning"] = (
        "Per-case last observed results from different compiler binaries; not a "
        "full-suite pass rate. Earlier passing cases were not rerun on every binary."
    )
    for path, report in sorted(reports, key=lambda item: item[1]["utc"]):
        revision = report["upstream"]["commit"]
        if history.get("upstream", {}).get("commit", revision) != revision:
            raise ValueError("OpenJDK upstream revisions do not match")
        if len(report.get("driver_sha256", "")) != 64:
            raise ValueError("raw report must identify its frozen compiler binary")
        history["upstream"] = report["upstream"]
        try:
            recorded_path = path.resolve().relative_to(ROOT).as_posix()
        except ValueError:
            recorded_path = str(path.resolve())
        run = {
            "utc": report["utc"],
            "raw_report": recorded_path,
            "report_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "driver_sha256": report["driver_sha256"],
            "counts": report["counts"],
        }
        for key in ("adapter_sha256", "source_selector_sha256", "stdout_policy_sha256", "diagnostic_output_policy_sha256", "test_description_schema"):
            if key in report: run[key] = report[key]
        runs[recorded_path] = run
        for case in report["cases"]:
            if case["status"] in {"not_run", "unsupported"}:
                continue
            if retired.get(case["id"], {}).get("retired_utc", "") >= report["utc"]:
                continue
            if cases.get(case["id"], {}).get("observed_utc", "") > report["utc"]:
                continue
            cases[case["id"]] = {
                "status": case["status"],
                "driver_sha256": report["driver_sha256"],
                "raw_report": recorded_path,
                "observed_utc": report["utc"],
                "failure_kind": failure_kind(case),
            }
            retired.pop(case["id"], None)
            for key in ("adapter_sha256", "source_selector_sha256", "stdout_policy_sha256", "diagnostic_output_policy_sha256", "test_description_schema"):
                if key in report: cases[case["id"]][key] = report[key]
        if report["utc"] >= history.get("latest_utc", ""):
            history.update(latest_report=recorded_path, latest_utc=report["utc"],
                           latest_driver_sha256=report["driver_sha256"],
                           latest_selected_counts=report["counts"])
        if (report["options"].get("max_tests") == 0
                and not any(report["options"].get(key) for key in ("includes", "case_list", "failed_from"))
                and not any(case["status"] == "not_run" for case in report["cases"])):
            if report["utc"] >= history.get("latest_full_baseline", {}).get("utc", ""):
                inventory = {case["id"] for case in report["cases"]}
                for identity in set(cases) - inventory:
                    if cases[identity]["observed_utc"] > report["utc"]: continue
                    retired[identity] = dict(cases.pop(identity), retired_utc=report["utc"],
                        retired_by=recorded_path, retirement_reason="No test description with this ID in the latest completed full inventory; not counted as a pass")
                history["latest_full_baseline"] = run
    history["runs"] = sorted(runs.values(), key=lambda run: run["utc"])
    history["last_observed_counts"] = dict(collections.Counter(case["status"] for case in cases.values()))
    history["last_observed_failure_kinds"] = dict(collections.Counter(
        case["failure_kind"] for case in cases.values() if case["status"] in FAILURES))
    return sorted(case_id for case_id, case in cases.items() if case["status"] in FAILURES)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", nargs="+", type=Path, help="raw adapter report.json files")
    parser.add_argument("--history", type=Path, default=ROOT / "results/openjdk-failure-history.json")
    parser.add_argument("--remaining", type=Path, default=ROOT / "results/openjdk-remaining.txt")
    args = parser.parse_args()
    history = json.loads(args.history.read_text(encoding="utf-8")) if args.history.exists() else {}
    reports = [(path, json.loads(path.read_text(encoding="utf-8"))) for path in args.reports]
    remaining = update(history, reports)
    args.history.write_text(json.dumps(history, ensure_ascii=True, indent=2) + "\n", encoding="utf-8")
    args.remaining.write_text("\n".join(remaining) + ("\n" if remaining else ""), encoding="utf-8")
    print(json.dumps({"remaining_failures": len(remaining), "last_observed_counts": history["last_observed_counts"]}))


if __name__ == "__main__":
    main()
