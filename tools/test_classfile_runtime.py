import hashlib
import copy
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import CLASSFILE_POLICY, classfile_module_options, classfile_source_roles, discover, run_case


class ClassfileRuntimeTests(unittest.TestCase):
    SOURCE = b'''/* @test
 * @library /tools/lib
 * @modules jdk.compiler/com.sun.tools.javac.util
 *          jdk.jdeps/com.sun.tools.classfile
 * @run main Reader
 */
import com.sun.tools.classfile.ClassFile;
import com.sun.tools.javac.util.Assert;
class Reader {public static void main(String[] args) throws Exception {
 ClassFile own=ClassFile.read(Reader.class.getResourceAsStream("Reader.class"));
 Assert.check(own.methods.length>0);
}}
'''

    def fixture(self, folder):
        source = folder / "Reader.java"
        source.write_bytes(self.SOURCE)
        sha = hashlib.sha256(self.SOURCE).hexdigest()
        entry = dict(source_sha256=sha, main="Reader", unused_libraries=["/tools/lib"],
                     module_exports=["jdk.compiler/com.sun.tools.javac.util", "jdk.jdeps/com.sun.tools.classfile"],
                     target_sources={"Reader.java": sha})
        return source, entry

    def test_only_reviewed_reader_bytes_receive_module_access_and_target_roles(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            source, entry = self.fixture(folder)
            with patch.dict(CLASSFILE_POLICY["cases"], {"Reader.java#1": entry}):
                case, = discover(folder)
                self.assertEqual(case["status"], "not_run")
                self.assertEqual(case["source_roles"]["sources"][0]["role"], "target_java_source")
                options = classfile_module_options(case)
                self.assertEqual(options[:2], ["--add-modules", "jdk.compiler,jdk.jdeps"])
                self.assertIn("jdk.jdeps/com.sun.tools.classfile=ALL-UNNAMED", options)
                source.write_bytes(self.SOURCE + b"// changed bytes\n")
                self.assertEqual(classfile_module_options(case), [])
                changed, = discover(folder)
                self.assertEqual(changed["status"], "unsupported")

    def test_compiler_api_processes_and_unreviewed_sources_keep_the_existing_guard(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            source, _ = self.fixture(folder)
            source.write_bytes(self.SOURCE.replace(b"ClassFile own=", b"javax.tools.ToolProvider.getSystemJavaCompiler(); ClassFile own="))
            case, = discover(folder)
            self.assertEqual(case["status"], "unsupported")
            self.assertEqual(classfile_module_options(case), [])

    def test_extra_implicit_source_or_changed_actions_cannot_extend_the_reviewed_closure(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            source, entry = self.fixture(folder)
            with patch.dict(CLASSFILE_POLICY["cases"], {"Reader.java#1": entry}):
                case, = discover(folder)
                helper = folder / "Helper.java"
                helper.write_text("class Helper {}", encoding="utf-8")
                self.assertIsNone(classfile_source_roles(case, folder, [source, helper]))
                case["actions"].append({"kind": "compile", "sources": [str(helper)]})
                self.assertIsNone(classfile_source_roles(case, folder, [source]))
                case["tags"].append(["modules", "", "jdk.compiler/com.sun.tools.javac.api"])
                self.assertEqual(classfile_module_options(case), [])

    def test_reviewed_compile_then_main_actions_preserve_flags_and_single_main(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            source, entry = self.fixture(folder)
            source.write_bytes(self.SOURCE.replace(b" * @run main Reader", b" * @compile -g Reader.java\n * @run main Reader"))
            entry["source_sha256"] = hashlib.sha256(source.read_bytes()).hexdigest()
            entry["target_sources"]["Reader.java"] = entry["source_sha256"]
            entry["actions"] = [
                {"kind": "compile", "sources": ["Reader.java"], "expect_failure": False,
                 "javac_flags": ["-g"], "diagnostic_reference": None},
                {"kind": "run", "main": "Reader", "args": []},
            ]
            with patch.dict(CLASSFILE_POLICY["cases"], {"Reader.java#1": entry}):
                case, = discover(folder)
                self.assertEqual(case["status"], "not_run")
                self.assertEqual(case["actions"][0]["javac_flags"], ["-g"])
                changed = copy.deepcopy(case)
                changed["actions"][0]["javac_flags"] = []
                self.assertIsNone(classfile_source_roles(changed, folder, [source]))
                entry["actions"].append({"kind": "run", "main": "Reader", "args": []})
                case["actions"].append({"kind": "run", "main": "Reader", "args": []})
                self.assertIsNone(classfile_source_roles(case, folder, [source]))

    def test_reviewed_multi_source_compile_requires_the_exact_target_closure(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            source, entry = self.fixture(folder)
            helper = folder / "Constants.java"
            helper.write_bytes(b"class Constants {static final int VALUE=1;}\n")
            source.write_bytes(self.SOURCE.replace(b" * @run main Reader", b" * @compile Reader.java Constants.java\n * @run main Reader"))
            entry["source_sha256"] = hashlib.sha256(source.read_bytes()).hexdigest()
            entry["target_sources"] = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in [source, helper]}
            entry["actions"] = [
                {"kind": "compile", "sources": ["Reader.java", "Constants.java"], "expect_failure": False,
                 "javac_flags": [], "diagnostic_reference": None},
                {"kind": "run", "main": "Reader", "args": []},
            ]
            with patch.dict(CLASSFILE_POLICY["cases"], {"Reader.java#1": entry}):
                case = next(item for item in discover(folder) if item["id"] == "Reader.java#1")
                self.assertEqual(case["status"], "not_run")
                self.assertIsNone(classfile_source_roles(case, folder, [source]))
                self.assertIsNotNone(classfile_source_roles(case, folder, [source, helper]))
                helper.write_bytes(b"class Constants {static final int VALUE=2;}\n")
                self.assertIsNone(classfile_source_roles(case, folder, [source, helper]))

    def test_only_exact_reviewed_initial_clean_actions_are_allowed(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary).resolve()
            source, entry = self.fixture(folder)
            source.write_bytes(self.SOURCE.replace(b" * @run main Reader", b" * @clean Reader$Nested\n * @run main Reader"))
            entry["source_sha256"] = hashlib.sha256(source.read_bytes()).hexdigest()
            entry["target_sources"]["Reader.java"] = entry["source_sha256"]
            entry["actions"] = [{"kind": "clean", "classes": ["Reader$Nested"]},
                                {"kind": "run", "main": "Reader", "args": []}]
            with patch.dict(CLASSFILE_POLICY["cases"], {"Reader.java#1": entry}):
                case, = discover(folder)
                self.assertEqual(case["status"], "not_run")
                self.assertEqual(case["actions"][0]["classes"], ["Reader$Nested"])
                case["actions"][0]["classes"] = ["Other"]
                self.assertIsNone(classfile_source_roles(case, folder, [source]))
                entry["actions"] = [{"kind": "run", "main": "Reader", "args": []},
                                    {"kind": "clean", "classes": ["Reader$Nested"]}]
                case["actions"] = copy.deepcopy(entry["actions"])
                self.assertIsNone(classfile_source_roles(case, folder, [source]))

    def test_only_reviewed_classfile_reader_commands_use_host_platform(self):
        for reviewed in [True, False]:
            with self.subTest(reviewed=reviewed), tempfile.TemporaryDirectory() as temporary:
                folder = Path(temporary).resolve()
                source, entry = self.fixture(folder)
                if not reviewed:
                    source = folder / "Ordinary.java"
                    source.write_text("/* @test\n * @compile Ordinary.java\n */class Ordinary {}", encoding="utf-8")
                with patch.dict(CLASSFILE_POLICY["cases"], {"Reader.java#1": entry}):
                    case = next(item for item in discover(folder) if Path(item["source"]) == source)
                    output = folder / "output"
                    output.mkdir()
                    jdk = folder / "jdk"
                    (jdk / "jmods").mkdir(parents=True)
                    for name in ["jdk.compiler.jmod", "jdk.jdeps.jmod"]:
                        (jdk / "jmods" / name).write_bytes(name.encode())
                    rust_commands = []

                    def execute(command, work, log, timeout, env):
                        if log.name.endswith("javac-compile"):
                            (work / "javac" / (source.stem + ".class")).write_bytes(b"native")
                        elif log.name.endswith("rust-compile"):
                            rust_commands.append(list(command))
                            (work / "rust" / (source.stem + ".class")).write_bytes(b"rust")
                        return {"status": "finished", "exit_code": 0, "stdout": "", "stderr": ""}

                    with patch("run_openjdk_tests.execute", side_effect=execute):
                        status = run_case(case, folder, output, folder / "driver", jdk,
                                          folder / "helpers", 30, os.environ.copy())
                    self.assertEqual(status, "passed")
                    self.assertEqual(len(rust_commands), 1)
                    self.assertEqual("--host-platform" in rust_commands[0], reviewed)


if __name__ == "__main__":
    unittest.main()
