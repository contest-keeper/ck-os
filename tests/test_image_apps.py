import os
from pathlib import Path
import shlex
import subprocess
import unittest


BASE = Path(__file__).resolve().parents[1]


def build_image(*args, env=None, ci=False):
    # The app checks run before the root check, so the script stops with its own error code.
    # The variable is set inside the shell command because WSL's bash does not pass Windows variables through.
    prefix = "GITHUB_ACTIONS=true " if ci else "GITHUB_ACTIONS= "
    return subprocess.run(
        ["bash", "-c", prefix + "exec bash tools/build-image " + " ".join(shlex.quote(a) for a in args)], cwd=BASE, env=os.environ | (env or {}), text=True, capture_output=True
    )


class SelectableAppsTests(unittest.TestCase):
    def test_every_row_is_complete_and_free(self):
        rows = [r for r in (BASE / "image/apps.tsv").read_text().splitlines() if r and not r.startswith("#")]
        self.assertTrue(rows)
        for row in rows:
            cells = row.split("\t")
            self.assertEqual(len(cells), 4, row)
            self.assertTrue(all(cells), row)

    def test_unknown_app_is_refused(self):
        result = build_image("--apps", "nope")
        self.assertEqual(result.returncode, 2)
        self.assertIn("unknown app 'nope'", result.stderr)

    def test_known_apps_pass_the_app_check(self):
        # A missing deb stops the script before the root check, so no image is ever built.
        result = build_image("--apps", "emacs,thonny", "--local-deb", "/no/such.deb")
        self.assertEqual(result.returncode, 2)
        self.assertNotIn("unknown app", result.stderr)
        self.assertIn("not readable", result.stderr)

    def test_local_deb_is_refused_in_ci(self):
        result = build_image("--local-deb", "tools/build-image", ci=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("local builds", result.stderr)

    def test_missing_local_deb_is_refused(self):
        result = build_image("--local-deb", "/no/such.deb")
        self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main()
