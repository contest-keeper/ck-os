"""Notices must expire and must not be critical (a critical pop-up stays over the contest page until clicked).

Run: python3 -m unittest discover -s tests -v
"""

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class NoticeTests(unittest.TestCase):
    def test_no_notice_asks_for_critical_urgency(self):
        for path in [ROOT / "crates/ck-agent/src/hub_commands.rs", ROOT / "image/keeper/rootfs/usr/local/bin/ck-messages"]:
            self.assertNotIn("urgency=critical", path.read_text(encoding="utf-8"), path)
            self.assertNotIn("Priority.URGENT", path.read_text(encoding="utf-8"), path)

    def test_the_debian_profile_installs_a_notification_daemon(self):
        profile = (ROOT / "image/profiles/debian/profile.sh").read_text(encoding="utf-8")
        self.assertIn("xfce4-notifyd", profile)
