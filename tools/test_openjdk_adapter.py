import os
from pathlib import Path
import tempfile
import subprocess
import unittest
from unittest.mock import patch

from run_openjdk_tests import LOCK, clean_output, discover, failed_case_ids, main_source, parse_action, run_case, save_report, selected_sources, tags_in_comments


def result(code=0, stderr="", status="finished"):
    return {"exit_code": code, "stderr": stderr, "stdout": "", "status": status}


class OpenJdkAdapterTests(unittest.TestCase):
    def test_interrupted_report_commit_preserves_previous_complete_json(self):
        import json
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "report.json"
            save_report(path, {"cases": ["previous"], "complete": False})
            with patch("run_openjdk_tests.os.replace", side_effect=OSError("interrupted")):
                with self.assertRaisesRegex(OSError, "interrupted"):
                    save_report(path, {"cases": ["new"], "complete": True})
            self.assertEqual(json.loads(path.read_text()), {"cases": ["previous"], "complete": False})
            save_report(path, {"cases": ["new"], "complete": True})
            self.assertEqual(json.loads(path.read_text()), {"cases": ["new"], "complete": True})

    def test_failed_selection_keeps_crashes_but_excludes_passes_and_reference_issues(self):
        statuses = ["passed", "outcome_only", "failed", "crashed", "timeout", "adapter_error",
                    "reference_incompatible", "reference_timeout", "unsupported", "not_run"]
        report = {"upstream": LOCK, "cases": [{"id": status, "status": status} for status in statuses]}
        self.assertEqual(failed_case_ids(report), {"failed", "crashed", "timeout", "adapter_error"})
        with self.assertRaisesRegex(ValueError, "revision"):
            failed_case_ids({"upstream": {"commit": "other"}, "cases": []})
        with self.assertRaisesRegex(ValueError, "raw report"):
            failed_case_ids({"upstream": LOCK, "counts": {"failed": 1}})

    def test_multiline_actions_and_multiple_headers_remain_separate(self):
        source = """/* copyright without test directives */
/*
 * @test id=first
 * @summary first case
 * @compile/fail/ref=Expected.out -XDrawDiagnostics
 *          A.java B.java
 */
/*
 * @test id=second
 * @run main/othervm Main arg
 */
class Main {}
"""
        tags = list(tags_in_comments(source))
        self.assertEqual(len(tags), 2)
        self.assertEqual(tags[0][-1], ["compile", "/fail/ref=Expected.out", "-XDrawDiagnostics A.java B.java"])
        self.assertEqual(tags[1][-1], ["run", "", "main/othervm Main arg"])

    def test_repeated_test_markers_in_one_comment_do_not_invent_default_run(self):
        source = "/*\n * @test /nodynamiccopyright/\n * @test\n * @compile/fail A.java\n */ class A {}"
        tags = list(tags_in_comments(source))
        self.assertEqual(len(tags), 1)
        self.assertEqual(tags[0][-1], ["compile", "/fail", "A.java"])
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory).resolve() / "A.java"
            path.write_text(source)
            cases = discover(path.parent)
            self.assertEqual(len(cases), 1)
            self.assertTrue(cases[0]["actions"][0]["expect_failure"])

    def test_inline_headers_are_read_but_embedded_source_strings_are_not_tests(self):
        source = '/* @test\n * @compile A.java\n */\nclass A { String s = "/* @test */"; }'
        tags = list(tags_in_comments(source))
        self.assertEqual(len(tags), 1)
        self.assertEqual(tags[0][-1], ["compile", "", "A.java"])

    def test_unknown_options_and_out_of_tree_sources_are_not_silently_ignored(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "A.java"
            source.write_text("class A {}")
            with self.assertRaisesRegex(ValueError, "unsupported compiler option"):
                parse_action("compile", "", "-Werror A.java", source, root)
            with self.assertRaisesRegex(ValueError, "outside suite or missing"):
                parse_action("compile", "", "../outside.java", source, root)
            with self.assertRaisesRegex(ValueError, "unsupported run mode"):
                parse_action("run", "", "junit A", source, root)

    def test_helpers_and_api_tests_are_classified_correctly(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "Helper.java").write_text("class Helper {}")
            (root / "Api.java").write_text("/*\n * @test\n */\nclass Api { javax.tools.JavaCompiler compiler; }")
            (root / "Main.java").write_text("/*\n * @test\n * @run main Main\n */\nclass Main {}")
            cases = discover(root)
            self.assertEqual(len(cases), 2)
            self.assertEqual(cases[0]["status"], "unsupported")
            self.assertEqual(cases[1]["status"], "not_run")

    def test_run_compile_and_clean_aliases_preserve_actions_and_references(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "A.java"
            source.write_text("class A {}")
            direct = parse_action("compile", "/fail/ref=A.out/timeout=4", "-XDrawDiagnostics A.java", source, root)
            alias = parse_action("run", "", "compile/fail/ref=A.out/timeout=4 -XDrawDiagnostics A.java", source, root)
            self.assertEqual(direct, alias)
            self.assertEqual(direct["timeout_seconds"], 4)
            self.assertEqual(parse_action("clean", "", "A p.* A$1 *", source, root),
                             parse_action("run", "", "clean A p.* A$1 *", source, root))
            for text in ("compile/process A.java", "compile -Werror A.java"):
                with self.assertRaisesRegex(ValueError, "unsupported"):
                    parse_action("run", "", text, source, root)

    def test_timeouts_clean_patterns_and_vm_options_are_strict(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "A.java"
            source.write_text("class A {}")
            for text in ("main/timeout=0 A", "main/timeout=abc A", "main/fail/fail A", "main -Xverify:none A",
                         "main --class-path elsewhere A", "clean ../A", "clean p.**", "clean A*", "clean/fail A"):
                with self.subTest(text=text), self.assertRaises(ValueError):
                    parse_action("run", "", text, source, root)
            with self.assertRaisesRegex(ValueError, "reserved test property"):
                parse_action("run", "", "main -Dtest.src=elsewhere A", source, root)
            action = parse_action("run", "", "main/othervm/fail/timeout=7 -ea -Xmx512m -Dvalue=ok A -argument", source, root)
            self.assertEqual(action["jvm_options"], ["-ea", "-Xmx512m", "-Dvalue=ok"])
            self.assertEqual(action["args"], ["-argument"])
            self.assertTrue(action["expect_failure"])

    def test_clean_exact_classes_keep_inner_classes_and_package_wildcards_keep_subpackages(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "p/sub").mkdir(parents=True)
            files = ["Outer.class", "Outer$1.class", "p/A.class", "p/resource.txt", "p/sub/B.class"]
            for name in files: (root / name).write_bytes(b"test artifact")
            self.assertEqual(clean_output(root, ["Outer", "Missing"]), ["Outer.class"])
            self.assertTrue((root / "Outer$1.class").is_file())
            self.assertEqual(set(clean_output(root, ["p.*"])), {"p/A.class", "p/resource.txt"})
            self.assertTrue((root / "p/sub/B.class").is_file())
            self.assertEqual(clean_output(root, ["*"]), ["Outer$1.class"])
            self.assertTrue((root / "p/sub/B.class").is_file())
            with self.assertRaisesRegex(ValueError, "outside test classes"):
                clean_output(root, ["../outside"])

    def test_discovery_keeps_clean_order_and_api_checks_for_run_compile_sources(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "A.java"
            source.write_text("/* @test\n * @run clean A\n * @run compile A.java\n * @clean p.*\n * @run main -Xverify:all A\n */ class A {}")
            case = discover(root)[0]
            self.assertEqual(case["status"], "not_run")
            self.assertEqual([a["kind"] for a in case["actions"]], ["clean", "compile", "clean", "run"])
            (root / "Api.java").write_text("class Api {javax.tools.JavaCompiler compiler;}")
            source.write_text("/* @test\n * @run compile Api.java\n */ class A {}")
            self.assertIn("test uses javac/processor APIs or an external harness/process", discover(root)[0]["unsupported_reasons"])

    def run_mock(self, actions, responses):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            suite = root / "suite"
            suite.mkdir()
            source = suite / "Main.java"
            source.write_text("class Other {}")
            for action in actions:
                if action["kind"] == "compile": action["sources"] = [str(source)]
            destination = root / "output"
            destination.mkdir()
            case = {"id": "Main.java#1", "source": str(source), "actions": actions}
            with patch("run_openjdk_tests.execute", side_effect=responses) as execute:
                status = run_case(case, suite, destination, root / "driver", root / "jdk", root / "helpers", 1, os.environ.copy())
                return status, execute.call_count

    def test_rejection_without_diagnostic_check_is_only_an_outcome_match(self):
        action = {"kind": "compile", "expect_failure": True, "javac_flags": [], "diagnostic_reference": "Expected.out"}
        status, _ = self.run_mock([action], [result(1), result(1)])
        self.assertEqual(status, "outcome_only")

    def test_compiler_crash_never_counts_as_an_expected_rejection(self):
        action = {"kind": "compile", "expect_failure": True, "javac_flags": [], "diagnostic_reference": None}
        status, _ = self.run_mock([action], [result(1), result(1, "thread panicked at compiler")])
        self.assertEqual(status, "crashed")

    def test_missing_main_after_implicit_compile_does_not_loop(self):
        status, calls = self.run_mock([{"kind": "run", "main": "Main", "args": []}], [result(), result(), result(1), result(1)])
        self.assertEqual(status, "reference_incompatible")
        self.assertEqual(calls, 4)

    def test_reference_failure_and_rust_timeout_are_distinct(self):
        action = {"kind": "compile", "expect_failure": False, "javac_flags": [], "diagnostic_reference": None}
        self.assertEqual(self.run_mock([action], [result(1), result(1)])[0], "reference_incompatible")
        self.assertEqual(self.run_mock([action], [result(), result(None, status="timeout")])[0], "timeout")
        negative = dict(action, expect_failure=True)
        self.assertEqual(self.run_mock([negative], [result(2, "reference compiler failure")])[0], "reference_incompatible")

    def test_expected_main_failure_checks_exception_type_and_still_verifies_classes(self):
        run = {"kind": "run", "main": "Main", "args": [], "expect_failure": True}
        exception = result(1, 'Exception in thread "main" java.lang.NullPointerException\n')
        status, calls = self.run_mock([run.copy()], [result(), result(), exception, exception, result(), result()])
        self.assertEqual(status, "outcome_only")
        self.assertEqual(calls, 6)
        wrong = result(1, 'Exception in thread "main" java.lang.NoSuchMethodError\n')
        status, _ = self.run_mock([run.copy()], [result(), result(), exception, wrong])
        self.assertEqual(status, "failed")
        launcher = result(1, 'Error: Could not find or load main class Main')
        self.assertEqual(self.run_mock([run.copy()], [result(), result(), launcher, launcher])[0], "reference_incompatible")

    def test_clean_occurs_between_compiles_for_both_compilers(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            suite = root / "suite"
            suite.mkdir()
            source = suite / "Main.java"
            source.write_text("class Main {}")
            output = root / "output"
            output.mkdir()
            compile_ = {"kind": "compile", "sources": [str(source)], "expect_failure": False,
                        "javac_flags": [], "diagnostic_reference": None, "timeout_seconds": 2}
            case = {"id": "Main.java#1", "source": str(source), "actions": [compile_, {"kind": "clean", "classes": ["Main"]}, compile_.copy()]}
            calls = []
            def execute(command, directory, log, timeout, env):
                if "compile" in log.name:
                    name = "javac" if "javac" in log.name else "rust"
                    artifact = directory / name / "Main.class"
                    self.assertFalse(artifact.exists(), "clean must remove each compiler's previous artifact")
                    artifact.write_bytes(b"class bytes")
                    self.assertEqual(timeout, 2)
                calls.append(command)
                return result()
            with patch("run_openjdk_tests.execute", side_effect=execute):
                self.assertEqual(run_case(case, suite, output, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), "passed")
            self.assertEqual(len(calls), 6)
            self.assertEqual(case["action_results"][1]["results"], {"javac": {"deleted": ["Main.class"]}, "rust": {"deleted": ["Main.class"]}})

    def test_deleted_dependencies_are_isolated_per_compiler_and_only_used_for_verification(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Main.java"
            source.write_text("class Main {}")
            output = root / "output"
            output.mkdir()
            compile_ = {"kind": "compile", "sources": [str(source)], "expect_failure": False,
                        "javac_flags": [], "diagnostic_reference": None}
            case = {"id": "Main.java#1", "source": str(source), "actions": [
                compile_, {"kind": "clean", "classes": ["Missing"]}, compile_.copy(),
                {"kind": "run", "main": "Main", "args": []}]}
            def execute(command, work, log, timeout, env):
                name = "javac" if "javac" in log.name else "rust"
                classes = work / name
                archive = work / (name + "-verification-dependencies")
                if "compile" in log.name:
                    self.assertNotIn(str(archive), [str(part) for part in command])
                    self.assertFalse((classes / "Missing.class").exists())
                    (classes / "Main.class").write_bytes(name.encode())
                    if log.name.startswith("0-"):
                        (classes / "Missing.class").write_bytes((name + " dependency").encode())
                    else:
                        self.assertEqual((archive / "Missing.class").read_bytes(), (name + " dependency").encode())
                else:
                    cp = str(command[command.index("-cp") + 1]).split(os.pathsep)
                    if log.name.endswith("-verify"):
                        self.assertIn(str(archive), cp)
                        self.assertLess(cp.index(str(classes)), cp.index(str(archive)))
                        self.assertEqual(Path(command[-1]).read_text(), "Main")
                    else:
                        self.assertNotIn(str(archive), cp)
                    self.assertFalse((classes / "Missing.class").exists())
                return result()
            with patch("run_openjdk_tests.execute", side_effect=execute):
                self.assertEqual(run_case(case, root, output, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), "passed")
            for name, result_ in case["action_results"][-1]["results"].items():
                import hashlib
                self.assertEqual(result_["verification_dependencies"], [{"classfile": "Missing.class",
                    "sha256": hashlib.sha256((name + " dependency").encode()).hexdigest()}])

    def test_clean_cannot_hide_an_earlier_class_inventory_mismatch(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Main.java"
            source.write_text("class Main {}")
            output = root / "output"
            output.mkdir()
            compile_ = {"kind": "compile", "sources": [str(source)], "expect_failure": False,
                        "javac_flags": [], "diagnostic_reference": None}
            case = {"id": "Main.java#1", "source": str(source), "actions": [compile_, {"kind": "clean", "classes": ["*"]}]}
            def execute(command, directory, log, timeout, env):
                name = "javac" if "javac" in log.name else "rust"
                (directory / name / ("Main.class" if name == "javac" else "Wrong.class")).write_bytes(b"class bytes")
                return result()
            with patch("run_openjdk_tests.execute", side_effect=execute):
                self.assertEqual(run_case(case, root, output, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), "failed")
            self.assertEqual(case["class_inventory"], {"missing": ["Main.class"], "extra": ["Wrong.class"]})
            self.assertEqual(len(case["action_results"]), 1)

    def test_runtime_options_and_timeout_are_used_without_disabling_verification(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Main.java"
            source.write_text("class Main {}")
            destination = root / "output"
            destination.mkdir()
            run = {"kind": "run", "main": "Main", "args": ["argument"], "jvm_options": ["-ea", "-Dvalue=ok"], "timeout_seconds": 3}
            case = {"id": "Main.java#1", "source": str(source), "actions": [run]}
            with patch("run_openjdk_tests.execute", side_effect=[result()] * 6) as execute:
                self.assertEqual(run_case(case, root, destination, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), "passed")
            for call in execute.call_args_list[2:4]:
                command = call.args[0]
                self.assertIn("-ea", command)
                self.assertIn("-Dvalue=ok", command)
                self.assertIn("-Xverify:all", command)
                self.assertEqual(command[-1], "argument")
                self.assertEqual(call.args[3], 3)

    def test_reference_selection_controls_rust_inputs_without_reference_classpath(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            suite = root / "suite"
            suite.mkdir()
            source = suite / "Main.java"
            source.write_text("class Main extends Dependency {}")
            dependency = suite / "Dependency.java"
            dependency.write_text("class Dependency {}")
            (suite / "UnrelatedBroken.java").write_text("this is intentionally invalid Java")
            destination = root / "output"
            destination.mkdir()
            compile_ = {"kind": "compile", "sources": [str(source)], "expect_failure": False, "javac_flags": [], "diagnostic_reference": None}
            case = {"id": "Main.java#1", "source": str(source), "actions": [compile_]}
            def execute(command, directory, log, timeout, env):
                if "javac-compile" in log.name:
                    selector = command.index("CompileWithSources")
                    requested = Path(command[selector + 1])
                    selected = Path(command[selector + 3])
                    self.assertEqual(len(requested.read_text(encoding="utf-8").splitlines()), 1)
                    selected.write_text(requested.read_text(encoding="utf-8") + str(dependency) + "\n", encoding="utf-8")
                    for name in ["Main", "Dependency"]: (directory / "javac" / (name + ".class")).write_bytes(b"reference")
                elif "rust-compile" in log.name:
                    inputs = Path(command[command.index("--sources") + 1]).read_text(encoding="utf-8").splitlines()
                    self.assertEqual({Path(path).name for path in inputs}, {"Main.java", "Dependency.java"})
                    classpath = Path(command[command.index("--classpath-file") + 1]).read_text(encoding="utf-8")
                    self.assertEqual(Path(classpath), directory / "rust")
                    for name in ["Main", "Dependency"]: (directory / "rust" / (name + ".class")).write_bytes(b"rust")
                return result()
            with patch("run_openjdk_tests.execute", side_effect=execute):
                self.assertEqual(run_case(case, suite, destination, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), "passed")
            inputs = case["action_results"][0]["input_sources"]
            self.assertEqual([(Path(p["source"]).name, p["role"]) for p in inputs], [("Main.java", "explicit"), ("Dependency.java", "implicit")])
            self.assertEqual(len(inputs[1]["source_sha256"]), 64)

    def test_main_build_uses_the_named_class_and_module_descriptors_stay_unsupported(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = root / "Driver.java"
            source.write_text("/* @test\n * @run main Actual\n */ class Driver {}")
            actual = root / "Actual.java"
            actual.write_text("class Actual {}")
            self.assertEqual(main_source(source, "Actual", root), actual)
            self.assertEqual(main_source(source, "Actual$Nested", root), actual)
            actual.write_text("class Actual {javax.tools.JavaCompiler compiler;}")
            self.assertIn("test uses javac/processor APIs or an external harness/process", discover(root)[0]["unsupported_reasons"])
            module = root / "module-info.java"
            module.write_text("module unsupported {}")
            with self.assertRaisesRegex(ValueError, "module descriptor"):
                parse_action("compile", "", "module-info.java", source, root)

    def test_selected_sources_rejects_paths_outside_test_roots(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            suite = root / "suite"
            copied = root / "copied"
            suite.mkdir()
            copied.mkdir()
            outside = root / "Outside.java"
            outside.write_text("class Outside {}")
            manifest = root / "selected.txt"
            manifest.write_text(str(outside) + "\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "outside the test source roots"):
                selected_sources(manifest, [], copied, suite, suite)


@unittest.skipUnless(os.environ.get("JAVA_HOME"), "JAVA_HOME must point to JDK 21")
class ReferenceSourceSelectionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory(prefix="javac-source-selection-")
        cls.root = Path(cls.temporary.name).resolve()
        cls.jdk = Path(os.environ["JAVA_HOME"])
        cls.helpers = cls.root / "helpers"
        cls.helpers.mkdir()
        helper = Path(__file__).resolve().parents[1] / "fixtures/verification/CompileWithSources.java"
        output = subprocess.run([str(cls.jdk / "bin/javac.exe"), "-encoding", "UTF-8", "--release", "21", "-d", str(cls.helpers), str(helper)], capture_output=True)
        if output.returncode: raise RuntimeError(output.stderr.decode("utf-8", errors="replace"))

    @classmethod
    def tearDownClass(cls): cls.temporary.cleanup()

    def setUp(self):
        self.case = Path(tempfile.mkdtemp(dir=self.root))
        self.sources = self.case / "source root 世界"
        (self.sources / "p").mkdir(parents=True)
        (self.sources / "q").mkdir()
        self.classes = self.case / "classes"
        self.classes.mkdir()
        (self.sources / "Main.java").write_text("import p.Dependency; class Main {public static void main(String[] args){System.out.println(Dependency.number());}}", encoding="utf-8")
        (self.sources / "p/Dependency.java").write_text("package p; public class Dependency {public static int number(){return q.Other.VALUE;}}", encoding="utf-8")
        (self.sources / "q/Other.java").write_text("package q; public class Other {public static int VALUE=7;}", encoding="utf-8")
        (self.sources / "UnrelatedBroken.java").write_text("invalid Java; class Main {}", encoding="utf-8")

    def compile(self):
        requested, options, selected, packages = [self.case / (name + ".txt") for name in ["requested", "options", "selected", "packages"]]
        requested.write_text(str(self.sources / "Main.java") + "\n", encoding="utf-8")
        arguments = ["-encoding", "UTF-8", "-proc:none", "--release", "21", "-implicit:class", "-sourcepath", str(self.sources),
                     "-classpath", str(self.classes), "-d", str(self.classes)]
        options.write_text("\n".join(arguments) + "\n", encoding="utf-8")
        command = [str(self.jdk / "bin/java.exe"), "-Dfile.encoding=UTF-8", "-Duser.language=en", "-cp", str(self.helpers), "CompileWithSources", str(requested), str(options), str(selected), str(packages)]
        output = subprocess.run(command, cwd=self.case, capture_output=True, timeout=20)
        return output, {Path(path).relative_to(self.sources).as_posix() for path in selected.read_text(encoding="utf-8").splitlines()}

    def test_transitive_selection_ignores_unrelated_invalid_source_and_preserves_inputs(self):
        before = {str(p): p.read_bytes() for p in self.sources.rglob("*.java")}
        result_, sources = self.compile()
        self.assertEqual(result_.returncode, 0, result_.stderr.decode("utf-8", errors="replace"))
        self.assertEqual(sources, {"Main.java", "p/Dependency.java", "q/Other.java"})
        self.assertEqual({str(p): p.read_bytes() for p in self.sources.rglob("*.java")}, before)
        result_ = subprocess.run([str(self.jdk / "bin/java.exe"), "-Xverify:all", "-cp", str(self.classes), "Main"], capture_output=True)
        self.assertEqual(result_.returncode, 0)
        self.assertEqual(result_.stdout.strip(), b"7")

    def test_clean_reloads_missing_dependency_but_keeps_already_compiled_class(self):
        self.assertEqual(self.compile()[0].returncode, 0)
        other = self.classes / "q/Other.class"
        timestamp = other.stat().st_mtime_ns
        clean_output(self.classes, ["p.Dependency"])
        output, sources = self.compile()
        self.assertEqual(output.returncode, 0, output.stderr.decode("utf-8", errors="replace"))
        self.assertEqual(sources, {"Main.java", "p/Dependency.java"})
        self.assertEqual(other.stat().st_mtime_ns, timestamp)

    def test_rejected_compilation_still_records_its_implicit_source(self):
        (self.sources / "p/Dependency.java").write_text("package p; public class Dependency {public static int number(){return missing;}}", encoding="utf-8")
        output, sources = self.compile()
        self.assertEqual(output.returncode, 1)
        self.assertEqual(sources, {"Main.java", "p/Dependency.java"})

    def test_selector_harness_error_is_distinct_from_source_rejection(self):
        output = subprocess.run([str(self.jdk / "bin/java.exe"), "-cp", str(self.helpers), "CompileWithSources"], capture_output=True)
        self.assertEqual(output.returncode, 2)

    def test_unused_wildcard_imports_record_package_existence_without_parsing_or_emitting_types(self):
        (self.sources / "Main.java").write_text("import a.*; import b.*; public class Main {}", encoding="utf-8")
        for package in ["a", "b"]:
            (self.sources / package).mkdir()
            (self.sources / package / "Main.java").write_text("intentionally invalid source that must not be parsed", encoding="utf-8")
        output, sources = self.compile()
        self.assertEqual(output.returncode, 0, output.stderr.decode("utf-8", errors="replace"))
        self.assertEqual(sources, {"Main.java"})
        self.assertEqual(set((self.case / "packages.txt").read_text(encoding="utf-8").splitlines()), {"a", "b"})
        self.assertEqual({p.relative_to(self.classes).as_posix() for p in self.classes.rglob("*.class")}, {"Main.class"})

    def test_missing_package_queries_do_not_create_package_metadata(self):
        (self.sources / "Main.java").write_text("import missing.*; class Main {}", encoding="utf-8")
        output, sources = self.compile()
        self.assertEqual(output.returncode, 1)
        self.assertEqual(sources, {"Main.java"})
        self.assertNotIn("missing", (self.case / "packages.txt").read_text(encoding="utf-8").splitlines())


if __name__ == "__main__": unittest.main()
