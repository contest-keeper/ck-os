"""The published UEFI image is built with verity and boots through Debian's signed files, and the exact image is boot-tested.
Read as text, like test_workflow_permissions."""

import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
WORKFLOW = (BASE / ".github/workflows/keeper-image.yml").read_text(encoding="utf-8")
PROFILES = (BASE / ".github/workflows/image-profiles.yml").read_text(encoding="utf-8")
SMOKE = (BASE / "tools/qemu-smoke").read_text(encoding="utf-8")


class PublishedImageTests(unittest.TestCase):
    def test_the_published_build_boots_through_debians_signed_files_without_a_keeper_key(self):
        # A Keeper-signed boot image is refused by shim on every laptop that did not enrol our certificate.
        self.assertIn("--verity", WORKFLOW)
        for needle in ("CK_UKI", "--uki-key", "--uki-cert", "UKI_SIGNING"):
            self.assertNotIn(needle, WORKFLOW)

    def test_the_exact_image_is_booted_by_the_report_mode(self):
        self.assertIn('qemu-smoke "$RUNNER_TEMP/keeper-image/keeper-os-$KEEPER_IMAGE_VERSION.img" report', WORKFLOW)

    def test_the_pull_request_workflow_boots_a_publish_style_image_with_secure_boot(self):
        self.assertIn("published: true", PROFILES)
        self.assertIn("modes: report", PROFILES)
        self.assertIn("modes: verity-sb tamper-sb", PROFILES)

    def test_report_mode_asks_for_the_report_and_refuses_a_debug_build(self):
        self.assertIn("ck-selftest=1", SMOKE)
        self.assertIn("CK-SELFTEST-END", SMOKE)
        for field in ("debug_login=0", "serial_console=0", "verity=1", "secure boot true", "verity true"):
            self.assertIn(field, SMOKE)


if __name__ == "__main__":
    unittest.main()
