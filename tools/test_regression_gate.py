import unittest
from check_regressions import native_ok, upstream_issues


class RegressionGateTests(unittest.TestCase):
    def test_native_skips_crashes_and_binary_changes_are_not_passes(self):
        good = dict(exit_code=0, summaries=1, failed=0, ignored=0, filtered=0, unchanged=True)
        self.assertTrue(native_ok(good))
        for key, value in [("exit_code", 101), ("summaries", 0), ("failed", 1), ("ignored", 1), ("filtered", 1), ("unchanged", False)]:
            with self.subTest(key=key):
                self.assertFalse(native_ok(dict(good, **{key: value})))

    def test_full_gate_enforces_old_baseline_and_new_mandatory_cases_together(self):
        baseline = {"passed": ["old"], "outcome_only": []}
        raw = {"cases": [{"id": "old", "status": "outcome_only"}, {"id": "new", "status": "unsupported"}]}
        issues = upstream_issues(raw, baseline, {"new"})
        self.assertEqual(len(issues), 2)
        self.assertTrue(any("old" in issue for issue in issues))
        self.assertTrue(any("new" in issue for issue in issues))

    def test_former_pass_cannot_be_hidden_by_unsupported_or_weaker_diagnostics(self):
        baseline = {"passed": ["strict"], "outcome_only": ["partial"]}
        for status in ["unsupported", "outcome_only", "not_run", "reference_timeout", "failed"]:
            with self.subTest(status=status):
                raw = {"cases": [{"id": "strict", "status": status}, {"id": "partial", "status": "passed"}]}
                self.assertTrue(upstream_issues(raw, baseline))
        self.assertTrue(upstream_issues({"cases": []}, baseline))

    def test_mandatory_cases_require_actual_strict_passes(self):
        for status in ["unsupported", "outcome_only", "reference_incompatible", "not_run", "unknown_skip"]:
            with self.subTest(status=status):
                self.assertTrue(upstream_issues({"cases": [{"id": "fixed", "status": status}]}, {}, {"fixed"}))
        self.assertFalse(upstream_issues({"cases": [{"id": "fixed", "status": "passed"}]}, {}, {"fixed"}))

    def test_missing_unsupported_inventory_cannot_become_all_tests_passed(self):
        baseline = {"passed": ["good"], "inventory": ["good", "unsupported"]}
        self.assertTrue(upstream_issues({"cases": [{"id": "good", "status": "passed"}]}, baseline))
        self.assertTrue(upstream_issues({"cases": [{"id": "good", "status": "passed"}, {"id": "good", "status": "passed"}]}, {}))


if __name__ == "__main__":
    unittest.main()
