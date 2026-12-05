import hashlib
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from fetch_asmtools import jar_metadata
from run_openjdk_tests import discover, generated_classes, parse_action, run_case


class AsmtoolsFixtureTests(unittest.TestCase):
    def test_build_and_compile_select_assembly_without_accepting_java_module_or_mixed_flags(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Probe.java"
            source.write_text("class Probe {}")
            for name in ("module-info.jcod", "Outer$1$Inner.jasm", "A.jcod"):
                (root / name).write_text("author data")
            for target, mode in (("module-info", "jcoder"), ("Outer$1$Inner", "jasm")):
                action = parse_action("build", "", target, source, root)
                self.assertEqual(action["sources"], [])
                self.assertEqual(action["assemblies"][0]["mode"], mode)
            action = parse_action("compile", "", "A.jcod", source, root)
            self.assertEqual(action["kind"], "assembly_fixture")
            for tag, modifiers, words in (("compile", "/fail", "A.jcod"), ("compile", "", "-g A.jcod"),
                                          ("compile", "", "Probe.java A.jcod"), ("build", "", "Probe A"),
                                          ("compile", "", "../A.jcod"), ("compile", "", "module-info.java")):
                with self.subTest(words=words), self.assertRaises(ValueError):
                    parse_action(tag, modifiers, words, source, root)

    def test_fixture_only_and_post_compilation_assembly_do_not_become_language_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "A.jcod").write_text("author data")
            source = root / "Probe.java"
            for actions, reason in (("@compile A.jcod", "no compilation or runtime action"),
                                    ("@compile Probe.java\n * @compile A.jcod", "only one initial assembly fixture action is supported")):
                source.write_text("/* @test\n * " + actions + "\n */ class Probe {}")
                self.assertIn(reason, discover(root)[0]["unsupported_reasons"])

    def test_wrong_tool_hash_is_rejected_and_rewritten_fixtures_are_generated_outputs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            jar = root / "tool.jar"
            jar.write_bytes(b"untrusted tool")
            with self.assertRaisesRegex(ValueError, "pinned SHA-256"):
                jar_metadata(jar)
            fixture = root / "A.class"
            fixture.write_bytes(b"original fixture")
            inputs = {"A.class": hashlib.sha256(fixture.read_bytes()).hexdigest()}
            self.assertEqual(generated_classes(root, inputs), [])
            fixture.write_bytes(b"compiler replacement")
            self.assertEqual(generated_classes(root, inputs), [fixture])

    def test_identical_fixture_inputs_are_not_compiler_outputs_or_jvm_verification_targets(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            suite = root / "suite"
            suite.mkdir()
            source = suite / "Probe.java"
            source.write_text("/* @test\n * @build A\n * @compile Probe.java\n */ class Probe {}")
            fixture_source = suite / "A.jcod"
            fixture_source.write_text("author controlled bytes")
            case = discover(suite)[0]
            self.assertEqual(case["status"], "not_run")
            output = root / "output"
            output.mkdir()
            fixture_bytes = b"intentionally malformed class bytes"
            calls = []

            def execute(command, work, log, timeout, env):
                calls.append(log.name)
                if "assembly" in log.name:
                    destination = Path(command[-2])
                    (destination / "A.class").write_bytes(fixture_bytes)
                elif "compile" in log.name:
                    compiler = "rust" if "rust" in log.name else "javac"
                    self.assertEqual((work / compiler / "A.class").read_bytes(), fixture_bytes)
                    (work / compiler / "Probe.class").write_bytes((compiler + " own compiler output").encode())
                    if compiler == "rust":
                        classpath = Path(command[command.index("--classpath-file") + 1]).read_text().strip()
                        self.assertEqual(classpath, str(work / "rust"))
                else:
                    names = Path(command[-1]).read_text().splitlines()
                    self.assertEqual(names, ["Probe"])
                return {"status": "finished", "exit_code": 0, "stdout": "", "stderr": ""}

            with patch("run_openjdk_tests.jar_metadata", return_value={"jar_sha256": "fixed tool hash"}), \
                    patch("run_openjdk_tests.execute", side_effect=execute):
                status = run_case(case, suite, output, root / "driver", root / "jdk", root / "helpers", 10, os.environ.copy(), root / "tool.jar")
            self.assertEqual(status, "passed")
            self.assertEqual(calls, ["0-assembly-0", "1-javac-compile", "1-rust-compile", "javac-verify", "rust-verify"])
            assembly = case["action_results"][0]
            self.assertEqual(assembly["role"], "assembly_fixture")
            self.assertEqual(assembly["source_inputs"][0]["source_sha256"], hashlib.sha256(fixture_source.read_bytes()).hexdigest())
            self.assertEqual(assembly["installed_inputs"]["javac"], assembly["installed_inputs"]["rust"])
            self.assertEqual(case["class_inventory"], {"missing": [], "extra": []})


if __name__ == "__main__": unittest.main()
