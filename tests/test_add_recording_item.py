import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path


class AddRecordingItemTest(unittest.TestCase):
    def test_adds_the_genmon_items_with_new_ids(self):
        script = Path(__file__).resolve().parents[1] / "image/keeper/add-recording-item.py"
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / "default.xml"
            config.write_text('''<channel name="xfce4-panel">
              <property name="panels"><property name="panel-1"><property name="plugin-ids">
                <value value="3"/><value value="7"/>
              </property></property></property>
              <property name="plugins">
                <property name="plugin-3" value="launcher"/>
                <property name="plugin-7" value="clock"/>
              </property>
            </channel>''', encoding="utf-8")
            subprocess.run([sys.executable, script, config], check=True)
            panel = ET.parse(config)
            rc = (Path(directory) / "genmon-8.rc").read_text(encoding="utf-8")
            countdown_rc = (Path(directory) / "genmon-9.rc").read_text(encoding="utf-8")

        self.assertIn("Command=/usr/local/bin/ck-recording-indicator\n", rc)
        ids = [item.get("value") for item in panel.findall(".//property[@name='plugin-ids']/value")]
        self.assertEqual(ids, ["3", "7", "8", "9", "10"])
        plugin = panel.find(".//property[@name='plugin-8']")
        self.assertEqual(plugin.get("value"), "genmon")
        self.assertEqual(plugin.find("./property[@name='command']").get("value"),
                         "/usr/local/bin/ck-recording-indicator")
        self.assertEqual(
            countdown_rc, "Command=/usr/local/bin/ck-countdown --line\nUseLabel=0\nUpdatePeriod=1000\n"
        )
        self.assertEqual(
            panel.find(".//property[@name='plugin-9']/property[@name='command']").get("value"),
            "/usr/local/bin/ck-countdown --line",
        )
        self.assertEqual(
            panel.find(".//property[@name='plugin-10']/property[@name='command']").get("value"),
            "/usr/local/bin/ck-battery",
        )

    def test_fails_on_a_panel_without_plugins(self):
        script = Path(__file__).resolve().parents[1] / "image/keeper/add-recording-item.py"
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / "default.xml"
            config.write_text('<channel name="xfce4-panel"/>', encoding="utf-8")
            result = subprocess.run([sys.executable, script, config], capture_output=True)
        self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
