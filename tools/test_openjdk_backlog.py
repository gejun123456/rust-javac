import unittest
from update_openjdk_backlog import backlog


def report():
    statuses = ["passed", "outcome_only", "unsupported", "failed", "reference_incompatible"]
    return {"options": {"max_tests": 0}, "driver_sha256": "a" * 64, "upstream": {"commit": "b" * 40},
            "counts": {status: 1 for status in statuses},
            "cases": [{"id": str(index), "status": status} for index, status in enumerate(statuses)]}


class FullInventoryBacklogTests(unittest.TestCase):
    def test_zero_compile_failures_still_keeps_unadapted_and_outcome_only_work(self):
        data = report()
        data["cases"][3]["status"] = "passed"
        data["counts"].update(passed=2, failed=0)
        result = backlog(data, "report.json", "c" * 64)
        self.assertEqual(result["strictly_passed"], 2)
        self.assertEqual(result["not_strictly_passed"], 3)
        self.assertFalse(result["all_listed_cases_strictly_passed"])
        self.assertEqual({case["status"] for case in result["cases"]},
                         {"outcome_only", "unsupported", "reference_incompatible"})

    def test_partial_selected_and_inconsistent_reports_cannot_replace_the_full_backlog(self):
        variants = []
        for key, value in [("max_tests", 10), ("case_list", "focus.txt"), ("includes", ["generics/*"]),
                           ("failed_from", "old.json")]:
            data = report()
            data["options"][key] = value
            variants.append(data)
        data = report()
        data["cases"][0]["status"] = "not_run"
        variants.append(data)
        data = report()
        data["counts"]["passed"] = 2
        variants.append(data)
        for data in variants:
            with self.subTest(data=data), self.assertRaises(ValueError):
                backlog(data, "report.json", "c" * 64)


if __name__ == "__main__":
    unittest.main()
