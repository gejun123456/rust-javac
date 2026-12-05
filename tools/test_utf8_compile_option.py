import tempfile
import unittest
from pathlib import Path

from run_openjdk_tests import parse_action


class Utf8CompileOptionTests(unittest.TestCase):
    def test_utf8_aliases_preserve_sources_flags_and_run_compile(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            source = root / "A.java"
            source.write_text('class A {String value="\u4e2d\u6587";}', encoding="utf-8")
            for encoding in ("utf8", "UTF8", "UTF-8", "utf-8"):
                with self.subTest(encoding=encoding):
                    action = parse_action("compile", "", f"-g -encoding {encoding} A.java", source, root)
                    self.assertEqual(action["sources"], [str(source.resolve())])
                    self.assertEqual(action["javac_flags"], ["-g", "-encoding", "UTF-8"])
                    indirect = parse_action("run", "", f"compile -encoding {encoding} A.java", source, root)
                    self.assertEqual(indirect["javac_flags"], ["-encoding", "UTF-8"])

    def test_other_encodings_and_missing_argument_remain_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            source = root / "A.java"
            source.write_text("class A {}", encoding="utf-8")
            for encoding in ("UTF-16", "GBK", "Cp1252", "UTF_8", "-g"):
                with self.subTest(encoding=encoding):
                    with self.assertRaisesRegex(ValueError, "unsupported compiler encoding"):
                        parse_action("compile", "", f"-encoding {encoding} A.java", source, root)
            with self.assertRaisesRegex(ValueError, "missing compiler encoding"):
                parse_action("compile", "", "-encoding", source, root)


if __name__ == "__main__":
    unittest.main()
