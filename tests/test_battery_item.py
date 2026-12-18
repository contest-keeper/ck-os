"""The panel's battery item: the laptop's own battery only, and nothing on a computer without one.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
tools/qemu-smoke (CK116) checks the booted image has the panel item.
"""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/usr/local/bin/ck-battery"


class BatteryItemTest(unittest.TestCase):
    def setUp(self):
        if shutil.which("bash") is None:
            self.skipTest("bash is not installed")
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)

    def supply(self, name, **files):
        folder = self.root / name
        folder.mkdir()
        for key, value in files.items():
            (folder / key).write_text(value + "\n", encoding="utf-8")

    def run_item(self):
        env = dict(os.environ, CK_POWER_SUPPLY=str(self.root))
        return subprocess.run(["bash", SCRIPT], env=env, capture_output=True, text=True, check=True).stdout

    def test_no_battery_shows_nothing(self):
        self.supply("AC", type="Mains", online="1")
        # A wireless mouse battery is not the laptop's.
        self.supply("hidpp_battery_0", type="Battery", scope="Device", capacity="50", status="Discharging")
        self.assertEqual(self.run_item(), "<txt> </txt>\n")

    def test_states(self):
        self.supply("BAT0", type="Battery", scope="System", capacity="76", status="Discharging")
        status = self.root / "BAT0/status"
        self.assertEqual(self.run_item(), "<txt>Battery 76%</txt>\n")
        status.write_text("Charging\n")
        self.assertEqual(self.run_item(), "<txt>Battery 76% (charging)</txt>\n")
        status.write_text("Not charging\n")
        self.assertEqual(self.run_item(), "<txt>Battery 76% (plugged in)</txt>\n")
        status.write_text("Discharging\n")
        (self.root / "BAT0/capacity").write_text("20\n")
        self.assertIn("Battery 20% (low)", self.run_item())

    def test_hostile_capacity_is_not_shown(self):
        self.supply("BAT0", type="Battery", capacity="<b>9</b>", status="Discharging")
        self.assertEqual(self.run_item(), "<txt> </txt>\n")


if __name__ == "__main__":
    unittest.main()
