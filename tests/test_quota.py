"""Run ck-quota in a scratch root with stub system tools (W1 1.8).

Run on Linux or WSL: python3 -m unittest discover -s tests -v
df and setquota are stubs. This does not replace the booted check CK112 in tools/qemu-smoke.
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/usr/local/sbin/ck-quota"
GIB = 1024**3
STUBS = {
    # The available bytes come from CK_AVAIL; CK_DF_FAIL makes df report nothing usable.
    "df": '#!/bin/sh\necho "Filesystem 1B-blocks Avail"\n[ -n "$CK_DF_FAIL" ] && echo "/dev/vda4 oops" || echo "/dev/vda4 $CK_AVAIL"\n',
    "setquota": '#!/bin/sh\necho "setquota $*" >>"$CK_CALLS"\n[ -z "$CK_SETQUOTA_FAIL" ] || exit 1\n',
}


class QuotaTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="ck-quota-test-")
        self.addCleanup(self.temp.cleanup)
        base = Path(self.temp.name)
        self.root = base / "root"
        (self.root / "home").mkdir(parents=True)
        self.bin = base / "bin"
        self.bin.mkdir()
        for name, text in STUBS.items():
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        self.calls = base / "calls.log"
        self.calls.write_text("")

    def run_quota(self, avail, **extra):
        env = dict(os.environ, **extra, PATH=f"{self.bin}:{os.environ['PATH']}", CK_ROOT=str(self.root),
                   CK_CALLS=str(self.calls), CK_AVAIL=str(avail))
        return subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True)

    def hard_limit_blocks(self):
        words = self.calls.read_text().split()
        self.assertEqual(words[:3], ["setquota", "-u", "contestant"], words)
        self.assertEqual(words[3], "0", "no soft limit")
        self.assertEqual(words[5:8], ["0", "0", "/dev/vda4"], "no inode limit, and the device is named")
        return int(words[4])

    def test_a_big_disk_gives_70_percent_of_the_free_space(self):
        result = self.run_quota(100 * GIB)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.hard_limit_blocks(), 70 * GIB // 1024)

    def test_a_small_disk_leaves_two_gib_free(self):
        # 70% of 4 GiB would leave 1.2 GiB; the space minus 2 GiB is the smaller limit.
        self.assertEqual(self.run_quota(4 * GIB).returncode, 0)
        self.assertEqual(self.hard_limit_blocks(), 2 * GIB // 1024)

    def test_the_limit_is_never_zero_because_zero_means_no_limit(self):
        for avail in (0, 1 * GIB, 2 * GIB):
            self.calls.write_text("")
            self.assertEqual(self.run_quota(avail).returncode, 0)
            self.assertGreater(self.hard_limit_blocks(), 0)

    def test_a_missing_free_space_figure_sets_nothing_and_fails(self):
        result = self.run_quota(0, CK_DF_FAIL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.calls.read_text(), "")
        self.assertFalse((self.root / "var/lib/ck/quota-applied").exists())

    def test_a_failed_setquota_fails_loudly_and_leaves_no_marker(self):
        result = self.run_quota(50 * GIB, CK_SETQUOTA_FAIL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ck-quota", result.stderr)
        self.assertFalse((self.root / "var/lib/ck/quota-applied").exists())

    def test_success_leaves_the_marker_that_stops_the_first_boot_unit(self):
        self.assertEqual(self.run_quota(50 * GIB).returncode, 0)
        self.assertTrue((self.root / "var/lib/ck/quota-applied").exists())

    def test_the_desktop_requires_the_quota_unit_so_a_failed_quota_blocks_login(self):
        conf = SCRIPT.parents[4] / "etc/systemd/system/display-manager.service.d/ck-quota.conf"
        lines = conf.read_text().splitlines()
        self.assertIn("Requires=ck-quota.service", lines)
        self.assertIn("After=ck-quota.service", lines)


if __name__ == "__main__":
    unittest.main()
