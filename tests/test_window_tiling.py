"""Dragging a window to a screen edge must fill that half (Windows-style split screen)."""

import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

XFCONF = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/etc/xdg/xdg-xubuntu/xfce4/xfconf/xfce-perchannel-xml"


def properties(name, group):
    channel = ET.parse(XFCONF / name).getroot()
    return {p.get("name"): p.get("value") for p in channel.find(f"./property[@name='{group}']").iter("property")}


class WindowTilingTests(unittest.TestCase):
    def test_edge_drag_tiles(self):
        # xfwm4 does not tile on move while wrap_windows is on, and wrapping needs more than one workspace.
        general = properties("xfwm4.xml", "general")
        self.assertEqual(general["tile_on_move"], "true")
        self.assertEqual(general["wrap_windows"], "false")
        self.assertEqual(general["workspace_count"], "1")

    def test_super_arrows_tile(self):
        keys = properties("xfce4-keyboard-shortcuts.xml", "xfwm4")
        self.assertEqual(keys["<Super>Left"], "tile_left_key")
        self.assertEqual(keys["<Super>Right"], "tile_right_key")


if __name__ == "__main__":
    unittest.main()
