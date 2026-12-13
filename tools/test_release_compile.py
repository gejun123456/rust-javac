import copy
import hashlib
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import run_openjdk_tests as adapter


class ReviewedReleaseCompileTests(unittest.TestCase):
    SOURCE = b'''/* @test
 * @compile A.java
 * @compile/fail/ref=A.out -XDrawDiagnostics --release 11 A.java
 */
interface A {}
'''

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.suite = Path(self.temporary.name).resolve()
        self.source = self.suite / "A.java"
        self.source.write_bytes(self.SOURCE)
        self.golden = self.suite / "A.out"
        self.golden.write_bytes(b"A.java:5:1: compiler.err.example\n1 error\n")
        digest = hashlib.sha256(self.SOURCE).hexdigest()
        self.policy = {
            "source_sha256": digest,
            "target_sources": {"A.java": digest},
            "diagnostic_references": {"A.out": hashlib.sha256(self.golden.read_bytes()).hexdigest()},
            "required_positive_classes": ["A.class"],
            "actions": [
                {"kind": "compile", "expect_failure": False, "sources": ["A.java"],
                 "javac_flags": [], "diagnostic_reference": None},
                {"kind": "compile", "expect_failure": True, "sources": ["A.java"],
                 "javac_flags": ["-XDrawDiagnostics"], "diagnostic_reference": "A.out", "release": 11},
            ],
        }
        self.patcher = patch.dict(adapter.RELEASE_COMPILE_POLICY["cases"], {"A.java#1": self.policy})
        self.patcher.start()
        self.addCleanup(self.patcher.stop)

    def discover(self):
        return next(case for case in adapter.discover(self.suite) if case["id"] == "A.java#1")

    def test_only_reviewed_original_bytes_enable_per_action_release(self):
        case = self.discover()
        self.assertEqual(case["status"], "not_run")
        self.assertEqual([action.get("release", 21) for action in case["actions"]], [21, 11])
        self.assertNotIn("--release", case["actions"][1]["javac_flags"])
        self.assertEqual(case["source_roles"]["family"], "reviewed_release_compile")
        self.source.write_bytes(self.SOURCE + b"// unreviewed change\n")
        self.assertEqual(self.discover()["status"], "unsupported")

    def test_golden_action_and_selected_source_changes_cannot_inherit_review(self):
        case = self.discover()
        self.assertIsNotNone(adapter.release_compile_source_roles(case, self.suite, [self.source]))
        extra = self.suite / "Extra.java"
        extra.write_text("class Extra {}", encoding="utf-8")
        self.assertIsNone(adapter.release_compile_source_roles(case, self.suite, [self.source, extra]))
        changed = copy.deepcopy(case)
        changed["actions"].pop()
        self.assertIsNone(adapter.release_compile_source_roles(changed, self.suite, [self.source]))
        self.golden.write_bytes(b"unreviewed golden\n")
        self.assertEqual(self.discover()["status"], "unsupported")

    def test_unreviewed_or_invalid_release_flags_are_still_rejected(self):
        with self.assertRaisesRegex(ValueError, "unsupported compiler option: --release"):
            adapter.parse_action("compile", "", "--release 11 A.java", self.source, self.suite)
        for options in ["--release", "--release 25", "--release 11 --release 17"]:
            with self.subTest(options=options), self.assertRaisesRegex(ValueError, "invalid or duplicate"):
                adapter.parse_action("compile", "", options + " A.java", self.source, self.suite, True)

    def run_reviewed(self, case, wrong_accept=False, extra_selected=False):
        if extra_selected:
            (self.suite / "Extra.java").write_text("class Extra {}", encoding="utf-8")
        output = self.suite / "output"
        output.mkdir()
        jdk = self.suite / "jdk"
        (jdk / "lib").mkdir(parents=True)
        (jdk / "lib/ct.sym").write_bytes(b"locked platform symbols")
        commands = []

        def execute(command, work, log, timeout, env):
            commands.append((log.name, list(command)))
            code = 0
            if log.name.endswith("javac-compile"):
                index = command.index("CompileWithSources")
                options = Path(command[index + 2]).read_text(encoding="utf-8").splitlines()
                release = options[options.index("--release") + 1]
                commands[-1] += (options,)
                if extra_selected:
                    extra = work / "sources/Extra.java"
                    extra.write_text("class Extra {}", encoding="utf-8")
                    with Path(command[index + 3]).open("a", encoding="utf-8") as selected:
                        selected.write(str(extra) + "\n")
                if release == "21":
                    (work / "javac/A.class").write_bytes(b"native class")
                else:
                    code = 1
            elif log.name.endswith("rust-compile"):
                release = command[command.index("--release") + 1]
                if release == "21":
                    (work / "rust/A.class").write_bytes(b"rust class")
                else:
                    code = 0 if wrong_accept else 1
            return {"status": "finished", "exit_code": code, "stdout": "", "stderr": ""}

        with patch.object(adapter, "execute", side_effect=execute), patch.object(
                adapter, "check_draw_diagnostics", return_value=("matched", {"matched": True})):
            status = adapter.run_case(case, self.suite, output, self.suite / "driver", jdk,
                                      self.suite / "helpers", 30, os.environ.copy())
        return status, commands

    def test_both_compilers_receive_each_release_and_positive_output_is_verified_before_failure(self):
        case = self.discover()
        status, commands = self.run_reviewed(case)
        self.assertEqual(status, "passed")
        reference = [entry[2] for entry in commands if entry[0].endswith("javac-compile")]
        self.assertEqual([options[options.index("--release") + 1] for options in reference], ["21", "11"])
        rust = [entry[1] for entry in commands if entry[0].endswith("rust-compile")]
        self.assertEqual([command[command.index("--release") + 1] for command in rust], ["21", "11"])
        self.assertTrue(all("--host-platform" not in command for command in rust))
        names = [entry[0] for entry in commands]
        self.assertLess(names.index("0-javac-release-verify"), names.index("1-javac-compile"))
        self.assertLess(names.index("0-rust-release-verify"), names.index("1-javac-compile"))
        for entry in commands:
            if entry[0].endswith("release-verify"):
                self.assertIn("-Xverify:all", entry[1])
                self.assertEqual(entry[1][-2], "VerifyClasses")
        self.assertEqual([stage["release"] for stage in case["action_results"] if stage["kind"] == "compile"], [21, 11])

    def test_wrong_acceptance_cannot_pass_the_reviewed_negative_action(self):
        status, _ = self.run_reviewed(self.discover(), wrong_accept=True)
        self.assertEqual(status, "failed")

    def test_implicit_sources_cannot_extend_the_reviewed_target_closure(self):
        status, commands = self.run_reviewed(self.discover(), extra_selected=True)
        self.assertEqual(status, "unsupported")
        self.assertFalse(any(entry[0].endswith("rust-compile") for entry in commands))


if __name__ == "__main__":
    unittest.main()
