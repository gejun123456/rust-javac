"""Regression tests for Class Compare against real javac class files."""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile

from compare_classfiles import compare, read_class, write_html

TOOL = Path(__file__).with_name("compare_classfiles.py")


def opaque_class(payload):
    utf8 = lambda text: b"\x01" + struct.pack(">H", len(text)) + text
    pool = utf8(b"Opaque") + b"\x07\x00\x01" + utf8(b"java/lang/Object") + b"\x07\x00\x03" + utf8(b"Custom")
    return (struct.pack(">IHHH", 0xcafebabe, 0, 52, 6) + pool
            + struct.pack(">HHHHHHH", 0x21, 2, 4, 0, 0, 0, 1)
            + struct.pack(">HI", 5, len(payload)) + payload)


class ClassCompareUnitTests(unittest.TestCase):
    def test_equal_length_unknown_attributes_are_not_equated(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            a, b = root / "a.class", root / "b.class"
            a.write_bytes(opaque_class(b"AAAA"))
            b.write_bytes(opaque_class(b"BBBB"))
            report = compare(a, b)
            self.assertEqual(report["classes_with_metadata_differences"], 1)
            self.assertFalse(report["coverage_complete"])
            self.assertEqual(len(report["opaque_attributes"]), 2)
            output = root / "result.json"
            result = subprocess.run([sys.executable, str(TOOL), str(a), str(b), "--output", str(output), "--fail-on-unparsed"], capture_output=True)
            self.assertEqual(result.returncode, 2)

    def test_bad_or_empty_input_is_an_error(self):
        with tempfile.TemporaryDirectory() as root:
            with self.assertRaisesRegex(ValueError, "no class files"):
                compare(Path(root), Path(root))
        with self.assertRaises(ValueError): read_class(b"not a class")
        with self.assertRaises(ValueError): read_class(opaque_class(b"A")[:-1])


@unittest.skipUnless(os.environ.get("JAVA_HOME"), "JAVA_HOME must point to JDK 21")
class JavacClassCompareTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory(prefix="class-compare-")
        cls.root = Path(cls.temp.name)
        javac = Path(os.environ["JAVA_HOME"]) / "bin" / ("javac.exe" if os.name == "nt" else "javac")
        for side, token in [("reference", "one"), ("actual", "two")]:
            directory = cls.root / side
            directory.mkdir()
            # Body/order changes perturb CP indices without metadata changes.
            stable = ('class Stable { public String a(){return "x";} public String b(){return "yy";} }'
                      if side == "reference" else 'class Stable { public String b(){return "zzzz";} public String a(){return "longer";} }')
            sources = {
                "Stable.java": stable,
                "Typed.java": 'import java.lang.annotation.*; import java.util.*; @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.TYPE_USE) @interface Mark { String value(); } class Typed { List<@Mark("' + token + '") String> field; }',
                "Rec.java": 'record Rec(int left, String right) {}' if side == "reference" else 'record Rec(String right, int left) {}',
                "Constants.java": 'class Constants { static final String VALUE = "' + token + '"; }',
                "module-info.java": 'module comparison { requires ' + ("" if side == "reference" else "static ") + 'java.logging; }',
            }
            for name, source in sources.items():
                (directory / name).write_text(source, encoding="utf-8")
            output = directory / "classes"
            result = subprocess.run([str(javac), "-encoding", "UTF-8", "-proc:none", "--release", "21", "-d", str(output)]
                                    + [str(directory / name) for name in sources], capture_output=True)
            if result.returncode: raise RuntimeError(result.stderr.decode("utf-8", errors="replace"))
        cls.a = cls.root / "reference/classes"
        cls.b = cls.root / "actual/classes"

    @classmethod
    def tearDownClass(cls): cls.temp.cleanup()

    def test_constant_pool_and_body_order_do_not_produce_metadata_differences(self):
        report = compare(self.a / "Stable.class", self.b / "Stable.class")
        self.assertFalse(report["differences"])
        self.assertTrue(report["coverage_complete"])

    def test_type_annotations_compare_values_not_only_lengths(self):
        report = compare(self.a, self.b, class_patterns=["Typed.class"])
        self.assertEqual(report["difference_categories"]["annotations"]["changes"], 1)
        left = read_class(self.a / "Typed.class")
        right = read_class(self.b / "Typed.class")
        attr = "RuntimeVisibleTypeAnnotations"
        self.assertEqual(left["fields"]["fieldLjava/util/List;"]["attributes"][attr][0]["path"], [[3, 0]])
        self.assertNotEqual(left["fields"]["fieldLjava/util/List;"]["attributes"][attr], right["fields"]["fieldLjava/util/List;"]["attributes"][attr])

    def test_records_modules_constants_and_archives_are_decoded(self):
        report = compare(self.a, self.b)
        for category in ["type_structure", "constants", "class_structure"]:
            self.assertIn(category, report["difference_categories"])
        self.assertTrue(report["coverage_complete"])
        record = read_class(self.a / "Rec.class")["attributes"]["Record"]
        self.assertEqual([component["name"] for component in record], ["left", "right"])
        with zipfile.ZipFile(self.root / "classes.jar", "w") as archive:
            for path in self.a.rglob("*.class"):
                archive.write(path, path.relative_to(self.a).as_posix())
        self.assertFalse(compare(self.a, self.root / "classes.jar")["differences"])

    def test_cli_html_filters_and_ci_exit_code(self):
        output = self.root / "report.json"
        html = self.root / "report.html"
        result = subprocess.run([sys.executable, str(TOOL), str(self.a), str(self.b), "--class", "Constants.class",
                                 "--output", str(output), "--html", str(html), "--fail-on-difference"], capture_output=True)
        self.assertEqual(result.returncode, 1)
        report = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(report["reference_classes"], 1)
        self.assertIn("Constants.class", html.read_text(encoding="utf-8"))
        ignored = compare(self.a, self.b, class_patterns=["Constants.class"], ignored_attributes=["ConstantValue"])
        self.assertFalse(ignored["differences"])
        with self.assertRaisesRegex(ValueError, "matched no"):
            compare(self.a, self.b, class_patterns=["no-such-class"])


if __name__ == "__main__": unittest.main()
