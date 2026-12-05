import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import fetch_testng
import testng_support
from run_openjdk_tests import API_TEST, discover, java_without_comments, parse_action


class TestNgSourceRolesTests(unittest.TestCase):
    def role(self, text, extra=False):
        with tempfile.TemporaryDirectory() as directory:
            suite = Path(directory).resolve()
            path = suite / "A.java"
            path.write_text(text, encoding="utf-8")
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            case = {"id": "A.java#1", "source_sha256": digest,
                    "actions": [{"kind": "run", "engine": "testng", "main": "A", "args": []}]}
            policy = {"family": "test", "cases": {case["id"]: {"source_sha256": digest, "target_sources": {"A.java": digest}}}}
            inputs = [path, suite / "Extra.java"] if extra else [path]
            with patch.object(testng_support, "POLICY", policy):
                return testng_support.source_roles(case, suite, inputs, java_without_comments, API_TEST)

    def test_only_reviewed_testng_target_closure_can_use_real_framework(self):
        self.assertIsNotNone(self.role("import org.testng.annotations.Test;@Test class A{}"))
        self.assertIsNone(self.role("import javax.tools.ToolProvider;class A{}"))
        self.assertIsNone(self.role("class A{JavacTask task;}"))
        self.assertIsNone(self.role("class A{}", extra=True))

    def test_testng_action_keeps_vm_properties_and_rejects_unimplemented_modifiers(self):
        action = parse_action("run", "", "testng/othervm -Duser.language=en -Duser.country=US A", Path("A.java"), Path.cwd())
        self.assertEqual(action["engine"], "testng")
        self.assertEqual(action["jvm_options"], ["-Duser.language=en", "-Duser.country=US"])
        for text in ["testng/fail A", "testng A ignoredArgument"]:
            with self.assertRaises(ValueError): parse_action("run", "", text, Path("A.java"), Path.cwd())

    def test_a_modified_framework_input_is_not_accepted(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "fake.jar"
            path.write_bytes(b"changed")
            with self.assertRaises(ValueError):
                fetch_testng.checked_bytes(path, {"file": "fake.jar", "size": 7, "sha256": "0" * 64})

    def test_unreviewed_testng_actions_stay_unsupported_even_without_api_markers(self):
        with tempfile.TemporaryDirectory() as directory:
            suite = Path(directory)
            (suite / "A.java").write_text("/* @test\n * @run testng A\n */class A{}", encoding="utf-8")
            case = discover(suite)[0]
            self.assertEqual(case["status"], "unsupported")
            self.assertIn("TestNG action is outside the reviewed source-role family", case["unsupported_reasons"])


class RealTestNgRunnerContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory()
        cls.root = Path(cls.temporary.name).resolve()
        cls.framework = fetch_testng.framework_metadata(fetch_testng.default_destination())
        cls.jdk = Path(os.environ["JAVA_HOME"])
        cls.helpers, cls.targets = cls.root / "helpers", cls.root / "targets"
        cls.helpers.mkdir()
        cls.targets.mkdir()
        cls.cp = os.pathsep.join(cls.framework["jars"])
        fixture = cls.root / "ContractFixtures.java"
        fixture.write_text(r'''import org.testng.annotations.*;
import org.testng.Assert;
public class ContractFixtures {
 public static class Base { @Test public void inherited(){Assert.assertTrue(true);} }
 @Test public static class Good extends Base {
  @BeforeMethod public void before(){Assert.assertEquals(1,1);}
  @DataProvider(name="numbers") public Object[][] values(){return new Object[][]{{1},{2}};}
  @Test(dataProvider="numbers") public void data(int value){Assert.assertTrue(value>0);}
  @Test(expectedExceptions=IllegalArgumentException.class) protected void expected(){throw new IllegalArgumentException();}
  public void plain(){Assert.assertEquals("real","real");}
 }
 public static class Empty {}
 @Test public static class Failing {public void assertion(){Assert.fail("must execute real assertions");}}
 @Test public static class Skipped {public void skip(){throw new org.testng.SkipException("must not count as pass");}}
 @Test public static class ConfigFail {
  @BeforeClass public void before(){Assert.fail("configuration failure");}
  public void subject(){}
 }
}''', encoding="utf-8")
        def compile(files, output):
            result = subprocess.run([str(cls.jdk / "bin/javac.exe"), "--release", "21", "-proc:none", "-cp", cls.cp,
                                     "-d", str(output)] + [str(file) for file in files], capture_output=True)
            if result.returncode: raise RuntimeError(result.stderr.decode("utf-8", errors="replace"))
        # These are framework contract fixtures, never original compiler-test targets.
        compile([fetch_testng.ROOT / "fixtures/verification/RunTestNG.java"], cls.helpers)
        compile([fixture], cls.targets)

    @classmethod
    def tearDownClass(cls):
        cls.temporary.cleanup()

    def run_fixture(self, name):
        report = self.root / (name + ".json")
        result = subprocess.run([str(self.jdk / "bin/java.exe"), "-Xverify:all", "-cp",
                                 os.pathsep.join([str(self.helpers), str(self.targets), self.cp]), "RunTestNG",
                                 "ContractFixtures$" + name, str(report)], cwd=self.root, capture_output=True)
        self.assertTrue(report.is_file(), result.stderr.decode("utf-8", errors="replace"))
        evidence = testng_support.execution_evidence(report, self.targets, self.framework)
        return result.returncode, evidence

    def test_real_engine_executes_class_inheritance_data_provider_and_expected_exception(self):
        code, evidence = self.run_fixture("Good")
        self.assertEqual(code, 0)
        self.assertTrue(evidence["complete_success"])
        self.assertEqual(evidence["counts"], {"passed": 5})
        self.assertEqual(evidence["configuration_counts"], {"passed": 5})
        self.assertEqual(sum("#data(" in identity for identity in evidence["execution_identities"]), 2)
        self.assertTrue(any("#expected(" in identity for identity in evidence["execution_identities"]))
        self.assertTrue(any("#inherited(" in identity for identity in evidence["execution_identities"]))

    def test_assertions_skips_configuration_failures_and_zero_execution_cannot_pass(self):
        for name in ["Failing", "Skipped", "ConfigFail", "Empty"]:
            with self.subTest(name=name):
                code, evidence = self.run_fixture(name)
                self.assertNotEqual(code, 0)
                self.assertFalse(evidence["complete_success"])

    def test_classpath_origin_substitution_is_rejected(self):
        _, evidence = self.run_fixture("Good")
        report = self.root / "wrong-origin.json"
        evidence["targetOrigin"] = self.helpers.as_uri() + "/"
        report.write_text(json.dumps(evidence), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "compiler output"):
            testng_support.execution_evidence(report, self.targets, self.framework)


if __name__ == "__main__": unittest.main()
