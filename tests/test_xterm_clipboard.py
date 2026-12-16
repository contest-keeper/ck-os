"""xterm is the only terminal on the stick; pin its copy and paste keys."""

import unittest
from pathlib import Path

RES = (Path(__file__).resolve().parents[1] / "image/keeper/rootfs/etc/skel/.Xresources").read_text(encoding="utf-8")


class XtermClipboardTests(unittest.TestCase):
    def test_paste_and_copy_keys(self):
        self.assertIn("selectToClipboard: true", RES)
        self.assertIn("Ctrl <Key>V: insert-selection(CLIPBOARD)", RES)
        self.assertIn("Ctrl Shift <Key>C: copy-selection(CLIPBOARD)", RES)

    def test_ctrl_c_stays_the_interrupt(self):
        self.assertNotIn("Ctrl <Key>C", RES)


if __name__ == "__main__":
    unittest.main()
