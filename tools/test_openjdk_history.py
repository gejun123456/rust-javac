import json
from pathlib import Path
import tempfile
import unittest

from update_openjdk_history import update


class HistoryTests(unittest.TestCase):
    def report(self, directory, utc, status, *, subset=False, revision="pinned"):
        path = Path(directory) / (utc + ".json")
        data = {
            "upstream": {"commit": revision}, "utc": utc,
            "driver_sha256": utc[0] * 64,
            "options": {"max_tests": 0, "case_list": "selection.txt" if subset else None},
            "counts": {status: 1}, "cases": [{"id": "Test.java#1", "status": status}],
        }
        path.write_text(json.dumps(data), encoding="utf-8")
        return path, data

    def test_newer_observations_survive_old_reports_and_unrun_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            history = {}
            update(history, [self.report(directory, "2", "passed")])
            remaining = update(history, [self.report(directory, "1", "failed"),
                                         self.report(directory, "3", "not_run")])
            self.assertEqual(remaining, [])
            self.assertEqual(history["cases"]["Test.java#1"]["status"], "passed")
            self.assertEqual(history["last_observed_counts"], {"passed": 1})

    def test_subset_fix_preserves_the_versioned_full_baseline(self):
        with tempfile.TemporaryDirectory() as directory:
            history = {}
            followup = self.report(directory, "2", "passed", subset=True)
            followup[1]["adapter_sha256"] = "a" * 64
            followup[1]["source_selector_sha256"] = "b" * 64
            followup[1]["stdout_policy_sha256"] = "c" * 64
            followup[1]["diagnostic_output_policy_sha256"] = "d" * 64
            remaining = update(history, [followup,
                                         self.report(directory, "1", "failed")])
            self.assertEqual(remaining, [])
            self.assertEqual(history["latest_full_baseline"]["counts"], {"failed": 1})
            self.assertEqual(history["latest_driver_sha256"], "2" * 64)
            self.assertEqual(len(history["runs"]), 2)
            self.assertEqual(history["runs"][-1]["adapter_sha256"], "a" * 64)
            self.assertEqual(history["cases"]["Test.java#1"]["adapter_sha256"], "a" * 64)
            self.assertEqual(history["runs"][-1]["source_selector_sha256"], "b" * 64)
            self.assertEqual(history["cases"]["Test.java#1"]["stdout_policy_sha256"], "c" * 64)
            self.assertEqual(history["runs"][-1]["diagnostic_output_policy_sha256"], "d" * 64)
            self.assertEqual(history["cases"]["Test.java#1"]["diagnostic_output_policy_sha256"], "d" * 64)

    def test_full_inventory_retires_phantom_descriptions_without_turning_them_into_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            history = {}
            old = self.report(directory, "1", "failed")
            old[1]["cases"].append({"id": "Phantom.java#2", "status": "failed"})
            update(history, [old])
            update(history, [self.report(directory, "2", "outcome_only", subset=True)])
            self.assertIn("Phantom.java#2", history["cases"])
            new = self.report(directory, "3", "outcome_only")
            new[1]["test_description_schema"] = 2
            self.assertEqual(update(history, [new]), [])
            self.assertNotIn("Phantom.java#2", history["cases"])
            self.assertEqual(history["retired_cases"]["Phantom.java#2"]["status"], "failed")
            self.assertEqual(history["last_observed_counts"], {"outcome_only": 1})
            self.assertEqual(history["latest_full_baseline"]["test_description_schema"], 2)
            self.assertEqual(update(history, [old]), [])
            self.assertNotIn("Phantom.java#2", history["cases"])

    def test_mixed_upstream_revisions_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            history = {}
            update(history, [self.report(directory, "1", "passed")])
            with self.assertRaisesRegex(ValueError, "upstream revisions"):
                update(history, [self.report(directory, "2", "passed", revision="different")])


if __name__ == "__main__":
    unittest.main()
