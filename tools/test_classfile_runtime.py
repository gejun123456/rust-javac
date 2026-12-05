import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import CLASSFILE_POLICY, classfile_module_options, classfile_source_roles, discover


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


if __name__ == "__main__":
    unittest.main()
