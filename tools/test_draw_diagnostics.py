import json
import base64
import subprocess
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import check_draw_diagnostics, diagnostic_golden_lines, run_case


def result(output="", code=1):
    return {"exit_code": code, "stderr": output, "stdout": "", "status": "finished"}


class DrawDiagnosticTests(unittest.TestCase):
    def test_reference_incompatibility_is_reported_before_rust_golden_differences(self):
        text = "Probe.java:1:20: compiler.err.int.number.too.large: 2147483648\n1 error\n"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report = root / "report.json"
            golden = root / "Expected.out"
            report.write_text(json.dumps({"schema": 1, "complete": True, "output": text}), encoding="utf-8")
            for incompatible in [text + "\n", text.replace("1:20", "1:21")]:
                golden.write_text(incompatible, encoding="utf-8")
                self.assertEqual(check_draw_diagnostics(report, result(text), result(text), golden)[0], "reference_incompatible")
            # Rust's stderr must still agree with its certificate before either
            # compiler's output is checked against an incompatible golden.
            self.assertEqual(check_draw_diagnostics(report, result(text + "extra\n"), result(text), golden)[0], "failed")

    def test_complete_report_checks_stderr_integrity_then_compares_golden_lines(self):
        text = "Probe.java:1:20: compiler.err.int.number.too.large: 2147483648\n1 error\n"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report = root / "report.json"
            golden = root / "Expected.out"
            golden.write_text(text, encoding="utf-8")
            report.write_text(json.dumps({"schema": 1, "complete": True, "output": text}), encoding="utf-8")
            self.assertEqual(check_draw_diagnostics(report, result(text), result(text.replace("\n", "\r\n")), golden)[0], "matched")
            for wrong in [text + "\n", text.replace("1:20", "1:21"), text.replace("2147483648", "-2147483648"), text.replace("\n1 error", " \n1 error")]:
                report.write_text(json.dumps({"schema": 1, "complete": True, "output": wrong}), encoding="utf-8")
                self.assertEqual(check_draw_diagnostics(report, result(wrong), result(text), golden)[0], "failed")
            report.write_text(json.dumps({"schema": 1, "complete": True, "output": text}), encoding="utf-8")
            self.assertEqual(check_draw_diagnostics(report, result(text + "extra\n"), result(text), golden)[0], "failed")
            self.assertEqual(check_draw_diagnostics(report, dict(result(text), stdout="noise"), result(text), golden)[0], "failed")
            self.assertEqual(check_draw_diagnostics(report, result(text), result("different"), golden)[0], "reference_incompatible")

    def test_incomplete_missing_and_invalid_reports_are_not_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "report.json"
            self.assertEqual(check_draw_diagnostics(path, result(), result(), None)[0], "incomplete")
            path.write_text(json.dumps({"schema": 1, "complete": False, "output": "unknown"}))
            self.assertEqual(check_draw_diagnostics(path, result(), result(), None)[0], "incomplete")
            for report in ["{", "[]", '{"schema":1,"complete":"true","output":""}', '{"schema":2,"complete":true,"output":""}']:
                path.write_text(report)
                self.assertEqual(check_draw_diagnostics(path, result(), result(), None)[0], "failed")

    def test_adapter_promotes_only_exact_complete_goldens_and_uses_a_fresh_sidecar(self):
        for complete, wrong, expected in [(True, False, "passed"), (True, True, "failed"), (False, False, "outcome_only")]:
            with self.subTest(complete=complete, wrong=wrong), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                suite = root / "suite"
                suite.mkdir()
                source = suite / "Probe.java"
                source.write_text("class Probe {int x=2147483648;}")
                text = "Probe.java:1:20: compiler.err.int.number.too.large: 2147483648\n1 error\n"
                (suite / "Expected.out").write_text(text)
                output = root / "output"
                output.mkdir()
                case = {"id": "Probe.java#1", "source": str(source), "actions": [{"kind": "compile", "sources": [str(source)], "expect_failure": True, "javac_flags": ["-XDrawDiagnostics"], "diagnostic_reference": "Expected.out"}]}
                def execute(command, directory, log, timeout, env):
                    if "rust-compile" in log.name:
                        self.assertIn("--draw-diagnostics", command)
                        path = Path(command[command.index("--diagnostics-file") + 1])
                        self.assertFalse(path.exists())
                        actual = text.replace("1:20", "1:21") if wrong else text
                        path.write_text(json.dumps({"schema": 1, "complete": complete, "output": actual}))
                        return result(actual)
                    return result(text)
                with patch("run_openjdk_tests.execute", side_effect=execute):
                    self.assertEqual(run_case(case, suite, output, root / "driver", root / "jdk", root / "helpers", 30, os.environ.copy()), expected)
                self.assertEqual(case["action_results"][0]["diagnostic_check"]["complete"], complete)



class DiagnosticGoldenLineTests(unittest.TestCase):
    def test_terminal_line_endings_are_optional_but_blank_lines_and_characters_are_preserved(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report, golden = root / "report.json", root / "Expected.out"
            text = "Probe.java:1:20: compiler.err.limit.dimensions\n1 error\n"
            report.write_text(json.dumps({"schema": 1, "complete": True, "output": text}), encoding="utf-8")
            for equivalent in [text, text[:-1], text.replace("\n", "\r"), text.replace("\n", "\r\n")]:
                golden.write_bytes(equivalent.encode("utf-8"))
                self.assertEqual(check_draw_diagnostics(report, result(text), result(text), golden)[0], "matched")
            for extra in [text + "\n", text.replace("1 error", "1 error "), text.replace("1 error", "1\terror"), text.replace("\n", "\u2028"), text.replace("\n", "\v")]:
                golden.write_bytes(extra.encode("utf-8"))
                self.assertEqual(check_draw_diagnostics(report, result(text), result(text), golden)[0], "reference_incompatible")
            # A missing final newline in actual stderr cannot be hidden behind
            # a different certificate, even when golden line comparison agrees.
            golden.write_text(text[:-1], encoding="utf-8")
            self.assertEqual(check_draw_diagnostics(report, result(text[:-1]), result(text), golden)[0], "failed")

    def test_line_splitting_matches_real_java_buffered_reader(self):
        home = os.environ.get("JAVA_HOME")
        if not home:
            self.skipTest("JAVA_HOME is required for the native BufferedReader oracle")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "ReadDiagnosticLines.java"
            source.write_text("""import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.Base64;
public class ReadDiagnosticLines {
 public static void main(String[] args) throws Exception {
  try(BufferedReader input=Files.newBufferedReader(Paths.get(args[0]),StandardCharsets.UTF_8)) {
   for(String line;(line=input.readLine())!=null;)
    System.out.println(Base64.getEncoder().encodeToString(line.getBytes(StandardCharsets.UTF_8)));
  }
 }
}
""", encoding="utf-8")
            bin_path = Path(home) / "bin"
            compiled = subprocess.run([str(bin_path / "javac.exe"), "-encoding", "UTF-8", "-d", str(root), str(source)], capture_output=True)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            samples = ["", "\n", "\r", "\r\n", "a", "a\n", "a\r", "a\r\n", "a\n\n", "\n\n", "a\r\nb\rc\n", "a \n", "a\t\n", "a\vb", "a\fb", "a\u0085b", "a\u2028b", "a\u2029b"]
            for text in samples:
                with self.subTest(text=repr(text)):
                    input_path = root / "input.txt"
                    input_path.write_bytes(text.encode("utf-8"))
                    native = subprocess.run([str(bin_path / "java.exe"), "-cp", str(root), "ReadDiagnosticLines", str(input_path)], capture_output=True)
                    self.assertEqual(native.returncode, 0, native.stderr)
                    lines = [base64.b64decode(line).decode("utf-8") for line in native.stdout.decode("ascii").splitlines()]
                    self.assertEqual(diagnostic_golden_lines(text), lines)

if __name__ == "__main__":
    unittest.main()
