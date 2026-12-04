"""Run ck-welcome in a scratch root with a stub zenity.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/patch/rootfs/usr/local/bin/ck-welcome"
# Prints each window it was asked for, then answers like a contestant who closes it.
ZENITY = '#!/bin/sh\nfor a; do case "$a" in --filename=*) echo "== window"; cat "${a#--filename=}";; esac; done\nexit 1\n'


class WelcomeTests(unittest.TestCase):
    def run_welcome(self, conf, welcome=""):
        with tempfile.TemporaryDirectory(prefix="ck-welcome-test-") as temp:
            base = Path(temp)
            (base / "etc/ck").mkdir(parents=True)
            (base / "etc/ck/recording.conf").write_text(conf)
            (base / "etc/ck/welcome.txt").write_text(welcome)
            (base / "zenity").write_text(ZENITY)
            (base / "zenity").chmod(0o755)
            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}", CK_ROOT=str(base))
            result = subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, encoding="utf-8")
            return result.stdout.split("== window\n")[1:]

    def test_the_privacy_notice_shows_even_with_recording_off_and_no_welcome_text(self):
        windows = self.run_welcome("MODE=off\n")
        self.assertEqual(len(windows), 1)
        self.assertIn("does not record the screen continuously", windows[0])
        self.assertIn("NOTĂ DE INFORMARE", windows[0])

    def test_the_notice_comes_first_and_says_where_recordings_go(self):
        windows = self.run_welcome("MODE=snapshots\nUPLOAD_STICK=stick-1\n", "Good luck!\n")
        self.assertEqual(len(windows), 2, "closing the notice must not skip the welcome text")
        self.assertIn("records snapshots of the screen during the contest. The recordings are uploaded", windows[0])
        self.assertEqual(windows[1], "Good luck!\n")


if __name__ == "__main__":
    unittest.main()
