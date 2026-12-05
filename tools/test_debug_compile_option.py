import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_openjdk_tests import parse_action, run_case


class DebugCompileOptionTests(unittest.TestCase):
    def test_full_debug_reaches_both_compilers_and_default_does_not_enable_locals(self):
        for full in (False, True):
            with self.subTest(full=full), tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                suite = root / "suite"
                suite.mkdir()
                source = suite / "Probe.java"
                source.write_text("class Probe {}", encoding="utf-8")
                action = parse_action("compile", "", ("-g " if full else "") + "Probe.java", source, suite)
                case = {"id": "Probe.java#1", "source": str(source), "actions": [action]}
                output = root / "output"
                output.mkdir()
                calls = []

                def execute(command, cwd, log, timeout, env):
                    calls.append(log.name)
                    if "rust-compile" in log.name:
                        self.assertEqual("--debug-locals" in command, full)
                    elif "javac-compile" in log.name:
                        index = command.index("CompileWithSources")
                        options = Path(command[index + 2]).read_text(encoding="utf-8").splitlines()
                        self.assertEqual("-g" in options, full)
                    return {"status": "finished", "exit_code": 0, "stdout": "", "stderr": ""}

                with patch("run_openjdk_tests.execute", side_effect=execute):
                    run_case(case, suite, output, root / "driver", root / "jdk", root / "helpers", 10, os.environ.copy())
                self.assertEqual(calls[:2], ["0-javac-compile", "0-rust-compile"])


if __name__ == "__main__":
    unittest.main()
