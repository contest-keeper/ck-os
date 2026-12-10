"""The Firefox policies that keep the browser from reaching around the proxy or the lock-down pages."""

import json
import unittest
from pathlib import Path

POLICIES = json.loads((Path(__file__).resolve().parents[1]
                       / "image/keeper/rootfs/usr/lib/firefox/distribution/policies.json").read_text(encoding="utf-8"))["policies"]


class FirefoxPolicyTests(unittest.TestCase):
    def test_encrypted_dns_is_off_and_locked(self):
        # DNS over HTTPS would send name lookups to a resolver of the browser's choosing instead of the stick's.
        self.assertEqual(POLICIES["DNSOverHTTPS"], {"Enabled": False, "Locked": True})

    def test_the_add_on_page_and_safe_mode_are_closed(self):
        for name in ("BlockAboutAddons", "DisableSafeMode", "BlockAboutConfig", "DisableDeveloperTools"):
            self.assertIs(POLICIES[name], True, name)

    def test_only_the_documentation_tree_is_allowed_under_file_urls(self):
        website_filter = POLICIES["WebsiteFilter"]
        self.assertIn("file:///*", website_filter["Block"])
        self.assertEqual(website_filter["Exceptions"], ["file:///opt/ck-docs/*"])

    def test_the_patch_drops_the_old_saved_policies(self):
        # ck-config rebuilds the policies from this copy, so a stick configured before the patch would lose the new ones.
        script = (Path(__file__).resolve().parents[1] / "image/patch/apply-to-image.sh").read_text(encoding="utf-8")
        self.assertIn("rm /usr/lib/firefox/distribution/policies.json.ck-image", script)


if __name__ == "__main__":
    unittest.main()
