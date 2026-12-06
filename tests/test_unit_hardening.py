"""The systemd hardening block is written out in each unit that carries it. This keeps the copies equal, so a
directive added to one is not forgotten in the others."""

import unittest
from pathlib import Path

UNITS = Path(__file__).resolve().parents[1] / "image/patch/rootfs/etc/systemd/system"
CARRIERS = ["ck-uplink", "ck-config", "ck-recording-upload", "ck-capture"]
# Directives every carrier must have, with the same value. Capability and address-family lists differ on purpose.
COMMON = {
    "LockPersonality": "yes", "RestrictNamespaces": "yes", "RestrictSUIDSGID": "yes", "RestrictRealtime": "yes",
    "ProtectKernelModules": "yes", "ProtectKernelLogs": "yes", "ProtectControlGroups": "yes", "ProtectClock": "yes",
    "SystemCallArchitectures": "native", "SystemCallFilter": "@system-service",
}
# Not every unit can have these (ck-config writes /etc and mounts), but a unit that has one must not weaken it.
OPTIONAL = {"ProtectHostname": "yes", "ProtectKernelTunables": "yes", "NoNewPrivileges": "yes"}


def settings(name):
    """The assignments of the [Service] section, by directive name; systemd ignores spaces around '='."""
    found = {}
    section = ""
    for line in (UNITS / f"{name}.service").read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line.startswith("[") and line.endswith("]"):
            section = line
        elif section == "[Service]" and "=" in line and not line.startswith("#"):
            key, _, value = line.partition("=")
            found.setdefault(key.strip(), []).append(value.strip())
    return found


class UnitHardeningTests(unittest.TestCase):
    def test_every_carrier_has_the_common_block(self):
        for name in CARRIERS:
            have = settings(name)
            for key, value in COMMON.items():
                self.assertEqual(have.get(key), [value], f"{name}: {key}")
            for key, value in OPTIONAL.items():
                self.assertIn(have.get(key, [value]), ([value],), f"{name}: {key}")

    def test_capture_stays_on_this_machine(self):
        have = settings("ck-capture")
        self.assertEqual(have["IPAddressDeny"], ["any"])
        self.assertEqual(have["IPAddressAllow"], ["localhost"])


if __name__ == "__main__":
    unittest.main()
