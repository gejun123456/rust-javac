import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import STDOUT_POLICIES, normalize_runtime_stdout, runtime_stdout_policy


class RuntimeOutputTests(unittest.TestCase):
    def test_object_ids_keep_aliases_counts_classes_and_other_values(self):
        policy = {"identity_classes": ["C"]}
        normal = lambda text: normalize_runtime_stdout(text, policy)
        expected = normal("C@1\nC@2\nC@1\nvalue=3\n")
        self.assertEqual(expected, normal("C@abc\nC@def\nC@abc\nvalue=3\n"))
        for bad in ["C@abc\nC@abc\nC@def\nvalue=3\n", "C@abc\nC@def\nvalue=3\n",
                    "D@abc\nC@def\nD@abc\nvalue=3\n", "C@abc\nC@def\nC@abc\nvalue=4\n"]:
            self.assertNotEqual(expected, normal(bad))
        self.assertEqual(normal("value=0xabc\nD@abc\n"), "value=0xabc\nD@abc\n")

    def test_hidden_lambda_method_blocks_preserve_all_signatures_and_boundaries(self):
        policy = STDOUT_POLICIES["policies"]["lambda/methodReference/BridgeMethod.java#1"]
        one = "header\npublic void BridgeMethod$$Lambda/0xabc.m(java.lang.String)\npublic void BridgeMethod$$Lambda/0xabc.m(java.lang.Object)\nfooter\n"
        other = "header\npublic void BridgeMethod$$Lambda/0xdef.m(java.lang.Object)\npublic void BridgeMethod$$Lambda/0xdef.m(java.lang.String)\nfooter\n"
        normal = lambda text: normalize_runtime_stdout(text, policy)
        self.assertEqual(normal(one), normal(other))
        self.assertNotEqual(normal(one), normal(other.replace("java.lang.String", "java.lang.Integer")))
        self.assertNotEqual(normal(one), normal(other.replace("public void BridgeMethod$$Lambda/0xdef.m(java.lang.String)\n", "")))
        self.assertNotEqual(normal(one), normal(other.replace(".m(java.lang.String)", ".m(java.lang.Object)")))
        self.assertNotEqual(normal(one), normal(other.replace("\npublic void", "\nseparator\npublic void", 1)))

    def test_lambda_this_logs_preserve_receiver_alias_and_captured_values(self):
        policy = STDOUT_POLICIES["policies"]["lambda/funcInterfaces/LambdaTest1.java#1"]
        normal = lambda text: normalize_runtime_stdout(text, policy)
        one = 'method this:LambdaTest1@abc\nlambda this:LambdaTest1@abc\nN:1 n:2\n'
        two = one.replace('@abc', '@def')
        self.assertEqual(normal(one), normal(two))
        self.assertNotEqual(normal(one), normal(two.replace('lambda this:LambdaTest1@def', 'lambda this:LambdaTest1@123')))
        self.assertNotEqual(normal(one), normal(two.replace('n:2', 'n:3')))

    def test_reflection_test_logs_keep_every_method_and_semantic_line(self):
        policy = STDOUT_POLICIES["policies"]["StringsInSwitch/OneCaseSwitches.java#1"]
        method = "Testing method public static int OneCaseSwitches.{}(java.lang.String,java.util.Set,boolean)\n"
        first, second = method.format("first"), method.format("second")
        end = "Testing expression evaluation.\n"
        normal = lambda text: normalize_runtime_stdout(text, policy)
        self.assertEqual(normal(first + second + end), normal(second + first + end))
        for bad in [first + end, first + first + end, second + first + "different result\n", first + end + second]:
            self.assertNotEqual(normal(first + second + end), normal(bad))

    def test_policies_require_both_discovered_and_staged_source_hashes(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "Main.java"
            source.write_bytes(b"class Main {}")
            digest = hashlib.sha256(source.read_bytes()).hexdigest()
            policy = {"id": "test", "source_sha256": digest}
            with patch.dict(STDOUT_POLICIES["policies"], {"Main.java#1": policy}, clear=True):
                case = {"id": "Main.java#1", "source_sha256": digest}
                self.assertEqual(runtime_stdout_policy(case, source), policy)
                self.assertIsNone(runtime_stdout_policy({"id": "Main.java#1"}, source))
                self.assertIsNone(runtime_stdout_policy({**case, "id": "Other.java#1"}, source))
                source.write_bytes(b"class Main {int changed;}")
                self.assertIsNone(runtime_stdout_policy(case, source))

    def test_unprofiled_output_is_compared_exactly(self):
        output = "C@dead\npublic int X.method()\nvalue=0xabcdef\n"
        self.assertEqual(normalize_runtime_stdout(output, None), output)


if __name__ == "__main__": unittest.main()
