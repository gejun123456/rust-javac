"""Regression for Unicode/long runtime classpaths in the OSS benchmark."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from benchmark_oss_workers import runtime_command


class RuntimeClasspathTests(unittest.TestCase):
    def test_unicode_and_long_classpath_loads_real_class(self):
        jdk = os.environ.get("JAVA_HOME")
        suffix = ".exe" if os.name == "nt" else ""
        javac = str(Path(jdk) / "bin" / ("javac" + suffix)) if jdk else shutil.which("javac")
        java = str(Path(jdk) / "bin" / ("java" + suffix)) if jdk else shutil.which("java")
        if not javac or not java or not Path(javac).is_file() or not Path(java).is_file():
            self.skipTest("A JDK is needed for the real launcher regression")
        with tempfile.TemporaryDirectory(prefix="oss-classpath-") as directory:
            root = Path(directory)
            classes = root / "编译结果"
            classes.mkdir()
            source = root / "ClasspathProbe.java"
            source.write_text('''import java.nio.file.*;
public class ClasspathProbe {
 public static void main(String[] args) throws Exception {
  Path actual=Paths.get(ClasspathProbe.class.getProtectionDomain().getCodeSource().getLocation().toURI()).toRealPath();
  if(!actual.equals(Paths.get(args[0]).toRealPath()))throw new AssertionError("wrong class origin");
  System.out.println("UNICODE_CLASSPATH_OK");
 }
}
''', encoding="utf-8")
            built = subprocess.run([javac, "-proc:none", "-d", str(classes), str(source)], capture_output=True, timeout=60)
            self.assertEqual(built.returncode, 0, built.stderr)
            # Exceed Windows' command-line limit while preserving Unicode.
            cp = os.pathsep.join([str(root / ("absent-" + "x" * 80 + str(n))) for n in range(400)] + [str(classes)])
            self.assertGreater(len(cp), 32767)
            command = runtime_command([java, "-Xverify:all", "-cp", cp, "ClasspathProbe", str(classes)], root / "runtime")
            self.assertLess(len(subprocess.list2cmdline(command)), 32767)
            result = subprocess.run(command, capture_output=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"UNICODE_CLASSPATH_OK", result.stdout)


if __name__ == "__main__":
    unittest.main()
