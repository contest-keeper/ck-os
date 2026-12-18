"""Keeper OS scrolls like Windows: a mouse wheel the usual way, a touchpad with the content following the fingers.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
This reads the Xorg file only; tools/qemu-smoke (CK29) checks the booted image has it.
"""

import re
import unittest
from pathlib import Path

CONF = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/etc/X11/xorg.conf.d/50-ck-scroll.conf"


class ScrollDirectionTest(unittest.TestCase):
    def test_mouse_normal_touchpad_natural(self):
        sections = re.findall(r'Section "InputClass"(.*?)EndSection', CONF.read_text(), re.S)
        self.assertEqual(len(sections), 2)
        mouse = [s for s in sections if 'MatchIsPointer "on"' in s]
        touchpad = [s for s in sections if 'MatchIsTouchpad "on"' in s]
        self.assertEqual(len(mouse), 1)
        self.assertEqual(len(touchpad), 1)
        # The mouse section must exclude touchpads, or Xorg's section order decides the touchpad direction.
        self.assertIn('MatchIsTouchpad "off"', mouse[0])
        self.assertIn('Option "NaturalScrolling" "false"', mouse[0])
        self.assertIn('Option "NaturalScrolling" "true"', touchpad[0])
        for s in sections:
            self.assertIn('MatchDriver "libinput"', s)


if __name__ == "__main__":
    unittest.main()
