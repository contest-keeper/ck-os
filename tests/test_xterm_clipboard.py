"""xterm is the only terminal on the stick; pin its copy and paste keys."""

import re
import unittest
from pathlib import Path

RES = (Path(__file__).resolve().parents[1] / "image/keeper/rootfs/etc/skel/.Xresources").read_text(encoding="utf-8")


class XtermClipboardTests(unittest.TestCase):
    def test_paste_and_copy_keys(self):
        # Selecting must fill PRIMARY (middle click) and CLIPBOARD, so selectToClipboard stays off.
        self.assertIn("selectToClipboard: false", RES)
        self.assertIn("<Btn1Up>: select-end(PRIMARY, CLIPBOARD, CUT_BUFFER0)", RES)
        self.assertIn("Ctrl <Key>V: insert-selection(CLIPBOARD)", RES)
        self.assertIn("Ctrl Shift <Key>V: insert-selection(CLIPBOARD)", RES)
        self.assertIn("Ctrl Shift <Key>C: copy-selection(CLIPBOARD)", RES)

    def test_ctrl_c_stays_the_interrupt(self):
        # Any binding of Ctrl+C without Shift, whatever its case or modifier order, would swallow the interrupt.
        for line in RES.splitlines():
            key = re.search(r"^\s*(.*?)\s*<Key>\s*c\s*:", line, re.IGNORECASE)
            if key:
                self.assertIn("shift", key.group(1).lower(), line)


if __name__ == "__main__":
    unittest.main()
