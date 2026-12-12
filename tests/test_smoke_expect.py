"""The qemu-smoke expect() helpers refuse a marker that is part of a command sent (its serial echo would satisfy it)."""

import re
import shutil
import subprocess
import unittest
from pathlib import Path

SMOKE = (Path(__file__).resolve().parents[1] / "tools/qemu-smoke").read_text(encoding="utf-8")
HELPERS = re.findall(r"^  expect\(\) \{ # expect MARKER DESCRIPTION\n.*?^  \}\n", SMOKE, re.M | re.S)


@unittest.skipUnless(shutil.which("bash"), "needs bash")
class SmokeExpectTests(unittest.TestCase):
    def run_expect(self, helper, marker, log_text):
        script = f"cmds=('echo X_$((1+1))' 'echo SAME_MARKER')\nlog=$(mktemp)\ncat >\"$log\" <<'LOG'\n{log_text}LOG\nfailed=0\n{helper}expect {marker!r} 'desc'\nrm -f \"$log\"\necho failed=$failed\n"
        # Bytes, so Windows does not turn the newlines into CRLF.
        out = subprocess.run(["bash", "-s"], input=script.encode(), capture_output=True, check=True)
        return (out.stdout + out.stderr).decode()

    def test_both_helpers_exist(self):
        self.assertEqual(len(HELPERS), 2)

    def test_a_marker_from_a_command_text_fails_even_when_logged(self):
        for helper in HELPERS:
            out = self.run_expect(helper, "SAME_MARKER", "echo SAME_MARKER\nSAME_MARKER\n")
            self.assertIn("failed=1", out)
            self.assertIn("part of a command sent", out)

    def test_a_computed_marker_passes_only_when_the_guest_prints_it(self):
        for helper in HELPERS:
            self.assertIn("failed=0", self.run_expect(helper, "X_2", "echo X_$((1+1))\nX_2\n"))
            self.assertIn("failed=1", self.run_expect(helper, "X_2", "echo X_$((1+1))\n"))


if __name__ == "__main__":
    unittest.main()
