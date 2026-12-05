import hashlib
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import discover, run_case


API_REASON = "test uses javac/processor APIs or an external harness/process"


def finished(code=0):
    return {"exit_code": code, "stderr": "", "stdout": "", "status": "finished"}


class CompileOnlySourceRolesTests(unittest.TestCase):
    def discover_text(self, text, dependencies=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "A.java").write_text(text, encoding="utf-8", newline="\n")
            for name, source in (dependencies or {}).items():
                (root / name).write_text(source, encoding="utf-8")
            return next(case for case in discover(root) if case["id"] == "A.java#1")

    def test_compile_only_api_references_in_comments_are_target_sources(self):
        text = "/* @test\n * @summary com.sun.tools.javac.code.Types crash\n * @compile A.java\n */\n// JavacTask is mentioned in an old stack trace\nclass A {}"
        case = self.discover_text(text)
        self.assertEqual(case["status"], "not_run")
        self.assertNotIn(API_REASON, case["unsupported_reasons"])
        roles = case["source_roles"]
        self.assertEqual(roles["family"], "compile_only_comment_references")
        self.assertEqual(roles["sources"][0]["role"], "target_java_source")
        self.assertEqual(roles["sources"][0]["source_sha256"], hashlib.sha256(text.encode()).hexdigest())

    def test_all_explicit_compilation_inputs_must_have_safe_roles(self):
        source = "/* @test\n * @summary JavaCompiler regression\n * @compile B.java\n * @compile A.java\n */class A {}"
        case = self.discover_text(source, {"B.java": "// JavacTool stack trace\nclass B {}"})
        self.assertEqual(case["status"], "not_run")
        self.assertEqual({Path(item["source"]).name for item in case["source_roles"]["sources"]}, {"A.java", "B.java"})
        case = self.discover_text(source, {"B.java": "class B { javax.tools.JavaCompiler compiler; }"})
        self.assertIn(API_REASON, case["unsupported_reasons"])

    def test_runtime_build_and_real_api_code_keep_the_existing_guard(self):
        for action in ["@run main A", "@build A\n * @compile A.java", "@clean A\n * @compile A.java"]:
            with self.subTest(action=action):
                case = self.discover_text("/* @test\n * @summary JavacTool regression\n * " + action + "\n */class A {}")
                self.assertIn(API_REASON, case["unsupported_reasons"])
        case = self.discover_text("/* @test\n * @compile A.java\n */class A { javax.tools.JavaCompiler compiler; }")
        self.assertIn(API_REASON, case["unsupported_reasons"])

    def test_strings_and_text_blocks_cannot_hide_active_api_references(self):
        bodies = [
            'class A { String value="/*"; javax.tools.JavaCompiler compiler; }',
            'class A { String value="//"; javax.tools.JavaCompiler compiler; }',
            'class A { String value="JavacTask"; }',
            'class A { String value="""\n/* literal, not a comment\n"""; javax.tools.JavaCompiler compiler; }',
        ]
        for body in bodies:
            with self.subTest(body=body):
                case = self.discover_text("/* @test\n * @summary JavacTool regression\n * @compile A.java\n */" + body)
                self.assertIn(API_REASON, case["unsupported_reasons"])

    def test_unicode_escape_boundaries_stay_guarded_but_comment_author_names_are_safe(self):
        for code in [r"// \u000a class A { javax.tools.JavaCompiler compiler; }", r"class A { Jav\u0061cTool compiler; }"]:
            case = self.discover_text("/* @test\n * @summary JavacTool regression\n * @compile A.java\n */" + code)
            self.assertIn(API_REASON, case["unsupported_reasons"])
        case = self.discover_text("/* @test\n * @summary JavacTool regression\n * @author von der Ah\\u00e9\n * @compile A.java\n */class A {}")
        self.assertEqual(case["status"], "not_run")

    def test_other_unsupported_directives_and_options_are_not_relaxed(self):
        for extra in ["@modules jdk.compiler", "@library /tools/lib"]:
            case = self.discover_text("/* @test\n * @summary JavacTool regression\n * " + extra + "\n * @compile A.java\n */class A {}")
            self.assertEqual(case["status"], "unsupported")
            self.assertTrue(any(reason.startswith("unsupported @") for reason in case["unsupported_reasons"]))
        case = self.discover_text("/* @test\n * @summary JavacTool regression\n * @compile -processor P A.java\n */class A {}")
        self.assertEqual(case["status"], "unsupported")
        self.assertIn(API_REASON, case["unsupported_reasons"])

    def test_wrong_acceptance_remains_failed_after_source_role_classification(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "A.java"
            source.write_text("/* @test\n * @summary com.sun.tools.javac crash\n * @compile/fail/ref=A.out -XDrawDiagnostics A.java\n */class A {}")
            case = discover(root)[0]
            output = root / "output"
            output.mkdir()
            with patch("run_openjdk_tests.execute", side_effect=[finished(1), finished(0)]):
                status = run_case(case, root, output, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy())
            self.assertEqual(status, "failed")

    def test_implicit_source_comments_are_allowed_but_real_api_dependencies_are_not(self):
        for dependency_text, expected in [("// JavacTool crash\nclass Dependency {}", "passed"), ("class Dependency {javax.tools.JavaCompiler compiler;}", "unsupported")]:
            with self.subTest(expected=expected), tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                source = root / "Main.java"
                source.write_text("class Main extends Dependency {}")
                dependency = root / "Dependency.java"
                dependency.write_text(dependency_text)
                output = root / "output"
                output.mkdir()
                action = {"kind": "compile", "sources": [str(source)], "expect_failure": False,
                          "javac_flags": [], "diagnostic_reference": None}
                case = {"id": "Main.java#1", "source": str(source), "actions": [action]}
                rust_called = []

                def execute(command, work, log, timeout, env):
                    if "javac-compile" in log.name:
                        index = command.index("CompileWithSources")
                        requested = Path(command[index + 1])
                        Path(command[index + 3]).write_text(requested.read_text() + str(dependency) + "\n")
                        for name in ["Main", "Dependency"]:
                            (work / "javac" / (name + ".class")).write_bytes(b"reference")
                    elif "rust-compile" in log.name:
                        rust_called.append(True)
                        self.assertEqual(Path(Path(command[command.index("--classpath-file") + 1]).read_text()), work / "rust")
                        for name in ["Main", "Dependency"]:
                            (work / "rust" / (name + ".class")).write_bytes(b"rust")
                    return finished()

                with patch("run_openjdk_tests.execute", side_effect=execute):
                    self.assertEqual(run_case(case, root, output, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), expected)
                self.assertEqual(bool(rust_called), expected == "passed")


if __name__ == "__main__":
    unittest.main()
