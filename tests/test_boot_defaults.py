"""The stick's quiet boot, clock and hidden root disk are set in files nothing else reads; pin them."""

import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
BUILD = (BASE / "tools/build-image").read_text(encoding="utf-8")


class BootDefaultsTests(unittest.TestCase):
    def test_the_clock_defaults_to_bucharest(self):
        self.assertIn('/usr/share/zoneinfo/Europe/Bucharest "$MNT/etc/localtime"', BUILD)
        self.assertIn('echo Europe/Bucharest >"$MNT/etc/timezone"', BUILD)

    def test_the_stick_boots_quiet(self):
        # loglevel=3 is what the organiser chose: the UVC "Failed to query" lines are KERN_ERR and must go too.
        # The ring buffer (dmesg) and the journal keep everything.
        self.assertEqual(BUILD.count("quiet loglevel=3 systemd.show_status=auto rd.udev.log_level=3"), 2)

    def test_udisks_ignores_the_verity_root(self):
        rule = (BASE / "image/patch/rootfs/etc/udev/rules.d/60-ck-hide-root.rules").read_text(encoding="utf-8")
        self.assertIn('ENV{DM_NAME}=="ckroot", ENV{UDISKS_IGNORE}="1"', rule)


if __name__ == "__main__":
    unittest.main()
