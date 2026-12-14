"""Keeper OS ships Windows-style scrolling for mice and touchpads.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
This reads the Xorg file only; it does not replace a booted check with a touchpad.
"""

import re
import unittest
from pathlib import Path

CONF = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/etc/X11/xorg.conf.d/50-ck-scroll.conf"


class ScrollDirectionTest(unittest.TestCase):
    def test_mouse_and_touchpad_use_normal_scrolling(self):
        sections = re.findall(r'Section "InputClass"(.*?)EndSection', CONF.read_text(), re.S)
        for match in ('MatchIsPointer "on"', 'MatchIsTouchpad "on"'):
            with self.subTest(match=match):
                self.assertTrue(
                    any(match in s and 'Option "NaturalScrolling" "false"' in s and 'MatchDriver "libinput"' in s
                        for s in sections)
                )


if __name__ == "__main__":
    unittest.main()
