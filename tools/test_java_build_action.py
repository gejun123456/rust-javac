import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import discover, parse_action, run_case


class JavaBuildActionTests(unittest.TestCase):
    def test_java_build_sources_and_targets_are_explicit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "p").mkdir()
            source = root / "Probe.java"
            source.write_text("class Probe {}")
            dependency = root / "p/Dep.java"
            dependency.write_text("package p; public class Dep {}")
            action = parse_action("build", "", "p.Dep", source, root)
            self.assertEqual(action["kind"], "build")
            self.assertEqual(action["classes"], ["p.Dep"])
            self.assertEqual(action["sources"], [str(dependency)])
            for target in ("p.*", "p.Dep$Inner", "../outside", "module-info", "Missing"):
                with self.subTest(target=target), self.assertRaises(ValueError):
                    parse_action("build", "", target, source, root)
            with self.assertRaises(ValueError):
                parse_action("build", "/fail", "p.Dep", source, root)

    def test_discovery_checks_build_order_and_dependency_apis(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            dependency = root / "Dep.java"
            dependency.write_text("class Dep {}")
            source = root / "Probe.java"
            for actions in ("@compile Probe.java\n * @build Dep", "@build Dep\n * @build Dep\n * @compile Probe.java"):
                source.write_text("/* @test\n * " + actions + "\n */ class Probe {}")
                self.assertIn("only one initial Java @build action is supported", discover(root)[0]["unsupported_reasons"])
            source.write_text("/* @test\n * @build Dep\n * @compile Probe.java\n */ class Probe {}")
            dependency.write_text("class Dep {javax.tools.JavaCompiler compiler;}")
            self.assertIn("test uses javac/processor APIs or an external harness/process", discover(root)[0]["unsupported_reasons"])

    def test_build_clean_negative_compile_keep_independent_outputs_and_source_closure(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            suite = root / "suite"
            suite.mkdir()
            source = suite / "Probe.java"
            source.write_text("/* @test\n * @build Dep\n * @clean Closeable\n * @compile/fail/ref=Probe.out -XDrawDiagnostics Probe.java\n */ class Probe {}")
            (suite / "Dep.java").write_text("class Dep extends Needed {} interface Closeable {}")
            (suite / "Needed.java").write_text("class Needed {}")
            (suite / "Probe.out").write_text("reference error\n")
            original = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in suite.iterdir()}
            case = discover(suite)[0]
            self.assertEqual(case["status"], "not_run")
            self.assertEqual([action["kind"] for action in case["actions"]], ["build", "clean", "compile"])
            destination = root / "output"
            destination.mkdir()
            calls = []

            def execute(command, work, log, timeout, env):
                calls.append(log.name)
                if log.name.startswith("0-") and log.name.endswith("compile"):
                    compiler = "rust" if "rust" in log.name else "javac"
                    if compiler == "javac":
                        index = command.index("CompileWithSources")
                        selected = Path(command[index + 3])
                        selected.write_text(str(work / "sources/Dep.java") + "\n" + str(work / "sources/Needed.java") + "\n", encoding="utf-8")
                    else:
                        manifest = Path(command[command.index("--sources") + 1])
                        self.assertEqual({Path(line).name for line in manifest.read_text().splitlines()}, {"Dep.java", "Needed.java"})
                        self.assertEqual(list((work / "rust").glob("*.class")), [])
                    for name in ("Dep", "Needed", "Closeable"):
                        (work / compiler / (name + ".class")).write_bytes((compiler + " own output").encode())
                elif "build-" in log.name:
                    self.assertTrue((work / "javac/Closeable.class").is_file())
                    self.assertTrue((work / "rust/Closeable.class").is_file())
                else:
                    self.assertFalse((work / "javac/Closeable.class").exists())
                    self.assertFalse((work / "rust/Closeable.class").exists())
                    if "rust" in log.name:
                        path = Path(command[command.index("--diagnostics-file") + 1])
                        path.write_text(json.dumps({"schema": 1, "complete": False, "output": "known partial error\n"}))
                        classpath = Path(command[command.index("--classpath-file") + 1]).read_text().strip()
                        self.assertEqual(classpath, str(work / "rust"))
                    return {"status": "finished", "exit_code": 1, "stdout": "", "stderr": "known partial error\n"}
                return {"status": "finished", "exit_code": 0, "stdout": "", "stderr": ""}

            with patch("run_openjdk_tests.execute", side_effect=execute):
                status = run_case(case, suite, destination, root / "driver", root / "jdk", root / "helpers", 10, os.environ.copy())
            self.assertEqual(status, "outcome_only")
            self.assertEqual(calls, ["0-javac-compile", "0-rust-compile", "0-build-javac-verify", "0-build-rust-verify", "2-javac-compile", "2-rust-compile"])
            self.assertEqual([stage["kind"] for stage in case["action_results"]], ["build", "build-verification", "clean", "compile"])
            self.assertEqual({item["role"] for item in case["action_results"][0]["input_sources"]}, {"explicit", "implicit"})
            artifacts = case["action_results"][0]["build_artifacts"]
            self.assertEqual({entry["classfile"] for entry in artifacts["rust"]}, {"Dep.class", "Needed.class", "Closeable.class"})
            self.assertNotEqual(artifacts["rust"][0]["sha256"], artifacts["javac"][0]["sha256"])
            self.assertEqual(original, {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in suite.iterdir()})

    def test_missing_requested_class_does_not_pass_a_successful_build_command(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Probe.java"
            source.write_text("class Probe {}")
            (root / "Dep.java").write_text("class Wrong {}")
            case = {"id": "Probe.java#1", "source": str(source), "actions": [
                parse_action("build", "", "Dep", source, root),
                parse_action("compile", "", "Probe.java", source, root)]}
            output = root / "output"
            output.mkdir()
            def execute(command, work, log, timeout, env):
                compiler = "rust" if "rust" in log.name else "javac"
                (work / compiler / "Wrong.class").write_bytes(compiler.encode())
                return {"status": "finished", "exit_code": 0, "stdout": "", "stderr": ""}
            with patch("run_openjdk_tests.execute", side_effect=execute):
                status = run_case(case, root, output, root / "driver", root / "jdk", root / "helpers", 10, os.environ.copy())
            self.assertEqual(status, "reference_incompatible")
            self.assertEqual(case["action_results"][0]["missing_build_targets"], {"javac": ["Dep"]})


if __name__ == "__main__":
    unittest.main()
