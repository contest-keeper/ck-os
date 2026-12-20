import os
from pathlib import Path
import runpy
import tempfile
import unittest

TOOL = runpy.run_path(str(Path(__file__).resolve().parents[1] / "tools/prune-firmware"))


class PruneFirmwareTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="ck-firmware-test-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def add(self, *names):
        for name in names:
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).write_bytes(b"x")

    def left(self):
        return {path.relative_to(self.root).as_posix() for path in self.root.rglob("*") if not path.is_dir()}

    def test_only_superseded_wifi_versions_and_foreign_hardware_go(self):
        keep = ("iwlwifi-cc-a0-72.ucode", "iwlwifi-so-a0-gf-a0-89.ucode", "iwlwifi-so-a0-gf-a0.pnvm",
                "iwlwifi-zz-a0-10.ucode", "intel/ibt-20-1-4.sfi", "ath11k/QCA2066/hw2.1/amss.bin")
        gone = ("iwlwifi-cc-a0-70.ucode", "iwlwifi-cc-a0-90.ucode", "iwlwifi-so-a0-gf-a0-72.ucode",
                "ath11k/IPQ8074/hw2.0/q6.bin", "mediatek/mt7986_wm.bin")
        self.add(*keep, *gone)
        # 77 is missing, so the driver loads 72; so-a0 has its declared 89.
        patterns = {"iwlwifi-cc-a0-77.ucode", "iwlwifi-so-a0-gf-a0-89.ucode", "intel/ibt-11-5.sfi"}
        self.assertEqual(TOOL["prune"](str(self.root), patterns), sorted(gone))
        self.assertEqual(self.left(), set(keep))

    def test_a_file_a_module_names_stops_the_build(self):
        self.add("mediatek/mt7986_wm.bin")
        with self.assertRaisesRegex(SystemExit, "a module names these files"):
            TOOL["prune"](str(self.root), {"mediatek/mt7986_wm.bin"})
        self.assertEqual(self.left(), {"mediatek/mt7986_wm.bin"})

    def test_no_module_patterns_means_nothing_is_deleted(self):
        self.add("arm/mali.bin")
        with self.assertRaisesRegex(SystemExit, "nothing was deleted"):
            TOOL["prune"](str(self.root), set())
        self.assertEqual(self.left(), {"arm/mali.bin"})

    @unittest.skipIf(os.name == "nt", "needs symbolic links")
    def test_a_kept_link_keeps_its_target(self):
        self.add("arm/shared.bin", "keep.bin")
        (self.root / "link.bin").symlink_to("arm/shared.bin")
        self.assertEqual(TOOL["prune"](str(self.root), {"keep.bin", "link.bin"}), [])


if __name__ == "__main__":
    unittest.main()
