import struct
import tempfile
from pathlib import Path
import unittest

from compare_classfile_code import compare_code


def fixture(reverse=False, wide=False, changed=False, extra_reference=False):
    entries = [("name", "Utf8", "Example"), ("self", "Class", "name"),
        ("object_name", "Utf8", "java/lang/Object"), ("object", "Class", "object_name"),
        ("method_a", "Utf8", "a"), ("method_b", "Utf8", "b"),
        ("descriptor", "Utf8", "()Ljava/lang/String;"), ("code", "Utf8", "Code"),
        ("lines", "Utf8", "LineNumberTable"),
        ("hello_utf", "Utf8", "hello"), ("hello", "String", "hello_utf"),
        ("world_utf", "Utf8", "world"), ("world", "String", "world_utf")]
    if extra_reference: entries += [("unused_utf", "Utf8", "UnusedOwner"), ("unused", "Class", "unused_utf")]
    if reverse: entries.reverse()
    indices = {key: n + 1 for n, (key, _, _) in enumerate(entries)}
    u2 = lambda n: struct.pack(">H", n)
    u4 = lambda n: struct.pack(">I", n)
    pool = b""
    for key, kind, value in entries:
        if kind == "Utf8":
            raw = value.encode(); pool += b"\x01" + u2(len(raw)) + raw
        else: pool += bytes([7 if kind == "Class" else 8]) + u2(indices[value])
    methods = []
    for name, literal in [("method_a", "world" if changed else "hello"), ("method_b", "world")]:
        code = (b"\x13" + u2(indices[literal])) if wide else bytes([0x12, indices[literal]])
        return_offset = len(code); code += b"\xb0"
        lines = u2(2) + u2(0) + u2(1) + u2(return_offset) + u2(2)
        raw = u2(1) + u2(0) + u4(len(code)) + code + u2(0) + u2(1) + u2(indices["lines"]) + u4(len(lines)) + lines
        methods.append(u2(0x0009) + u2(indices[name]) + u2(indices["descriptor"]) + u2(1)
                       + u2(indices["code"]) + u4(len(raw)) + raw)
    if reverse: methods.reverse()
    return b"\xca\xfe\xba\xbe" + u2(0) + u2(52) + u2(len(entries) + 1) + pool + u2(0x21) + u2(indices["self"]) + u2(indices["object"]) + u2(0) + u2(0) + u2(2) + b"".join(methods) + u2(0)


class ClassfileCodeCompareTests(unittest.TestCase):
    def compare(self, first, second):
        with tempfile.TemporaryDirectory(prefix="class-code-") as directory:
            left, right = Path(directory) / "left.class", Path(directory) / "right.class"
            left.write_bytes(first); right.write_bytes(second)
            return compare_code(left, right)

    def test_cp_and_method_order_preserve_referenced_symbols(self):
        self.assertTrue(self.compare(fixture(), fixture(reverse=True))["equivalent"])

    def test_ldc_width_and_debug_pcs_normalize_to_instruction_positions(self):
        self.assertTrue(self.compare(fixture(), fixture(reverse=True, wide=True))["equivalent"])

    def test_a_changed_return_value_is_not_hidden_by_metadata_parity(self):
        result = self.compare(fixture(), fixture(changed=True))
        self.assertFalse(result["equivalent"])
        self.assertIn("code", result["changed_sections"])

    def test_unused_class_references_are_retained_in_the_comparison(self):
        result = self.compare(fixture(), fixture(extra_reference=True))
        self.assertFalse(result["equivalent"])
        self.assertIn("constant_pool", result["changed_sections"])


if __name__ == "__main__":
    unittest.main()
