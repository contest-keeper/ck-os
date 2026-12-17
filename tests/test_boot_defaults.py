"""The stick's quiet boot, clock and hidden root disk are set in files nothing else reads; pin them."""

import re
import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
BUILD = (BASE / "tools/build-image").read_text(encoding="utf-8")


class BootDefaultsTests(unittest.TestCase):
    def test_the_clock_defaults_to_bucharest(self):
        # Anchored to the line start so a commented-out command does not count.
        self.assertRegex(BUILD, r'(?m)^ln -sf /usr/share/zoneinfo/Europe/Bucharest "\$MNT/etc/localtime"$')
        self.assertRegex(BUILD, r'(?m)^echo Europe/Bucharest >"\$MNT/etc/timezone"$')

    def test_the_stick_boots_quiet(self):
        # loglevel=3 is what the organiser chose: the UVC "Failed to query" lines are KERN_ERR and must go too.
        # The ring buffer (dmesg) and the journal keep everything.
        # Each command line is checked on its own, as an active (uncommented) line.
        quiet = re.escape("quiet loglevel=3 systemd.show_status=auto rd.udev.log_level=3")
        self.assertRegex(BUILD, rf'(?m)^else\n\s*cat >"\$MNT/etc/default/grub.d/ck.cfg" <<EOF\nGRUB_CMDLINE_LINUX="{quiet} ')
        self.assertRegex(BUILD, rf'(?m)^\s*\[\[ \$SERIAL_CONSOLE -eq 1 \]\] \|\| uki_cmdline="\$uki_cmdline {quiet}"\n\s*ukify build')

    def test_udisks_ignores_the_verity_root(self):
        rule = (BASE / "image/patch/rootfs/etc/udev/rules.d/60-ck-hide-root.rules").read_text(encoding="utf-8")
        self.assertRegex(rule, r'(?m)^ENV\{DM_NAME\}=="ckroot", ENV\{UDISKS_IGNORE\}="1"$')


if __name__ == "__main__":
    unittest.main()
