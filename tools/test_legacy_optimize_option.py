import tempfile
import unittest
from pathlib import Path

from run_openjdk_tests import discover, parse_action


class LegacyOptimizeOptionTests(unittest.TestCase):
    def test_noop_flag_preserves_reference_flags_clean_and_runtime_actions(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Probe.java"
            source.write_text("/* @test\n * @run clean Probe\n * @run compile -O Probe.java\n * @run main Probe arg\n */ class Probe {}", encoding="utf-8")
            case = discover(root)[0]
            self.assertEqual(case["status"], "not_run")
            self.assertEqual([action["kind"] for action in case["actions"]], ["clean", "compile", "run"])
            self.assertEqual(case["actions"][1]["javac_flags"], ["-O"])
            self.assertEqual(case["actions"][2]["args"], ["arg"])
            direct = parse_action("compile", "", "-O Probe.java", source, root)
            self.assertEqual(direct, case["actions"][1])

    def test_similar_optimization_flags_are_not_silently_ignored(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Probe.java"
            source.write_text("class Probe {}", encoding="utf-8")
            for flag in ("-O0", "-O1", "-O2", "-O=1", "-o", "-Werror", "-XDoptimize"):
                with self.subTest(flag=flag), self.assertRaisesRegex(ValueError, "unsupported compiler option"):
                    parse_action("compile", "", f"{flag} Probe.java", source, root)


if __name__ == "__main__":
    unittest.main()
