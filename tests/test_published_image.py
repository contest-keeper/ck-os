"""The published UEFI image is built protected when the CI secrets exist, and the exact image is boot-tested.
Read as text, like test_workflow_permissions."""

import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
WORKFLOW = (BASE / ".github/workflows/keeper-image.yml").read_text(encoding="utf-8")
SMOKE = (BASE / "tools/qemu-smoke").read_text(encoding="utf-8")


class PublishedImageTests(unittest.TestCase):
    def test_the_published_build_is_protected_with_the_ci_secrets(self):
        for needle in ("secrets.CK_UKI_SIGNING_KEY", "secrets.CK_UKI_SIGNING_CERT", "--verity", "--uki-key", "--uki-cert"):
            self.assertIn(needle, WORKFLOW)

    def test_the_exact_image_is_booted_by_the_report_mode(self):
        self.assertIn('qemu-smoke "$RUNNER_TEMP/keeper-image/keeper-os-$KEEPER_IMAGE_VERSION.img" report', WORKFLOW)

    def test_a_throw_away_key_is_made_in_the_job_when_the_secrets_are_missing(self):
        self.assertIn("Keeper OS CI test boot key", WORKFLOW)

    def test_the_key_files_are_removed_at_the_end(self):
        self.assertIn("shred -u", WORKFLOW)

    def test_report_mode_asks_for_the_report_and_refuses_a_debug_build(self):
        self.assertIn("ck-selftest=1", SMOKE)
        self.assertIn("CK-SELFTEST-END", SMOKE)
        for field in ("debug_login=0", "serial_console=0", "signed_uki=1"):
            self.assertIn(field, SMOKE)


if __name__ == "__main__":
    unittest.main()
