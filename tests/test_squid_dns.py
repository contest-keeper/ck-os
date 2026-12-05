"""Squid reads the DNS servers once at start. At the first boot it starts before the Wi-Fi has any, so the dispatcher
must restart it when they appear (the first-boot bug: allowed sites blocked until a restart), and not otherwise."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "image"
SCRIPT = ROOT / "keeper/rootfs/etc/NetworkManager/dispatcher.d/90-ck-squid-dns"
SH = shutil.which("sh")


@unittest.skipUnless(SH, "no sh on this machine: the dispatcher test is skipped")
class SquidDnsTests(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, True)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        fake = bin_dir / "systemctl"
        fake.write_text(f'#!/bin/sh\necho "$@" >> "{self.dir}/calls"\n')
        fake.chmod(0o755)
        self.env = dict(os.environ, PATH=f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
                        CK_RESOLV=str(self.dir / "resolv.conf"), CK_STAMP=str(self.dir / "stamp"))

    def run_script(self, action):
        subprocess.run([SH, str(SCRIPT), "wlan0", action], env=self.env, check=True, timeout=30)

    def restarts(self):
        calls = self.dir / "calls"
        return calls.read_text().splitlines() if calls.exists() else []

    def test_servers_that_appear_after_squid_started_restart_it(self):
        self.run_script("squid-start")  # no resolv.conf yet, as at the first boot
        (self.dir / "resolv.conf").write_text("nameserver 192.168.1.1\n")
        self.run_script("up")
        self.assertEqual(self.restarts(), ["try-restart --no-block squid.service"])

    def test_unchanged_servers_leave_squid_alone(self):
        (self.dir / "resolv.conf").write_text("nameserver 192.168.1.1\n")
        self.run_script("squid-start")
        self.run_script("dhcp4-change")
        self.assertEqual(self.restarts(), [])

    def test_servers_replaced_by_a_dns_only_change_restart_it(self):
        resolv = self.dir / "resolv.conf"
        resolv.write_text("nameserver 192.168.1.1\n")
        self.run_script("squid-start")
        resolv.write_text("nameserver 192.168.1.2\n")
        self.run_script("dns-change")
        self.assertEqual(len(self.restarts()), 1)

    def test_a_delayed_update_of_a_non_empty_file_is_waited_for(self):
        resolv = self.dir / "resolv.conf"
        resolv.write_text("nameserver 192.168.1.1\n")
        self.run_script("squid-start")
        later = subprocess.Popen(
            [SH, "-c", f"sleep 2; echo 'nameserver 192.168.1.2' > '{resolv}'"], env=self.env)
        self.addCleanup(later.wait)
        self.run_script("dhcp4-change")
        self.assertEqual(len(self.restarts()), 1)

    def test_hostile_resolver_content_and_other_actions_do_nothing(self):
        resolv = self.dir / "resolv.conf"
        resolv.write_text("nameserver 10.0.0.1\nnameserver 10.0.0.2\n")
        self.run_script("squid-start")
        # Reordered servers, junk lines and shell metacharacters: same servers, and nothing is run.
        resolv.write_text("nameserver 10.0.0.2\n; touch pwned\n$(touch pwned)\n`touch pwned`\nnameserverX 1\nnameserver 10.0.0.1\n")
        self.run_script("dhcp4-change")
        self.run_script("down")
        self.run_script("hostname")
        self.assertEqual(self.restarts(), [])
        self.assertFalse(Path("pwned").exists())

    def test_the_units_are_wired_to_it(self):
        squid = (ROOT / "keeper/rootfs/etc/systemd/system/squid.service.d/10-ck.conf").read_text()
        self.assertIn("ExecStartPre=/etc/NetworkManager/dispatcher.d/90-ck-squid-dns ck squid-start", squid)
        config = (ROOT / "patch/rootfs/etc/systemd/system/ck-config.service").read_text()
        self.assertIn("Before=NetworkManager.service", config)


if __name__ == "__main__":
    unittest.main()
