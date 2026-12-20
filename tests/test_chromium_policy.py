"""The Chromium policies of the debian image: what Firefox's policy file did, so the browser cannot reach around the proxy."""

import json
import unittest
from pathlib import Path

MANAGED = Path(__file__).resolve().parents[1] / "image/profiles/debian/rootfs/etc/chromium/policies/managed"
KEEPER = json.loads((MANAGED / "10-ck-keeper.json").read_text(encoding="utf-8"))
BRANDING = json.loads((MANAGED / "20-ck-branding.json").read_text(encoding="utf-8"))


class ChromiumPolicyTests(unittest.TestCase):
    def test_the_proxy_is_the_sticks_squid(self):
        self.assertEqual(KEEPER["ProxySettings"], {"ProxyMode": "fixed_servers", "ProxyServer": "127.0.0.1:3128"})
        self.assertEqual(KEEPER["DnsOverHttpsMode"], "off")

    def test_developer_tools_private_windows_and_extensions_are_closed(self):
        self.assertEqual(KEEPER["DeveloperToolsAvailability"], 2)
        self.assertIs(KEEPER["RemoteDebuggingAllowed"], False)
        self.assertEqual(KEEPER["IncognitoModeAvailability"], 1)
        self.assertEqual(KEEPER["ExtensionInstallBlocklist"], ["*"])

    def test_only_the_documentation_tree_is_allowed_under_file_urls(self):
        self.assertIn("file://*", KEEPER["URLBlocklist"])
        self.assertIn("chrome://*", KEEPER["URLBlocklist"])
        self.assertEqual(KEEPER["URLAllowlist"], ["file:///opt/ck-docs/"])

    def test_the_documentation_exception_cannot_widen(self):
        # Firefox's WebsiteFilter.Exceptions was file:///opt/ck-docs/* and nothing else; the allowlist must stay that narrow.
        for entry in KEEPER["URLAllowlist"]:
            self.assertTrue(entry.startswith("file:///opt/ck-docs/"), entry)
            self.assertNotIn("..", entry)
            self.assertNotIn("*", entry)
        # Every other scheme that reads local files or the browser's own pages stays blocked.
        for blocked in ("file://*", "view-source:*", "ftp://*", "chrome://*"):
            self.assertIn(blocked, KEEPER["URLBlocklist"])

    def test_the_fallback_units_may_write_the_chromium_policy_folder(self):
        # set_fallback_https writes 30-ck-fallback.json (HttpsOnlyMode) there; the units are read only otherwise.
        units = Path(__file__).resolve().parents[1] / "image/patch/rootfs/etc/systemd/system"
        for name in ("ck-fallback", "ck-fallback-close", "ck-fallback-reset"):
            text = (units / f"{name}.service").read_text(encoding="utf-8")
            self.assertIn("-/etc/chromium/policies/managed", text, name)
        # The fallback file has its own number so it never shares a key with the other two.
        self.assertFalse((MANAGED / "30-ck-fallback.json").exists())

    def test_the_bookmarks_bar_is_shown_and_its_bookmarks_cannot_be_edited(self):
        # ck-agent writes the contest and Documentation straight into the profile's Bookmarks file.
        self.assertIs(KEEPER["BookmarkBarEnabled"], True)
        self.assertIs(BRANDING["EditBookmarksEnabled"], False)
        # A managed folder would show the bookmarks twice.
        self.assertNotIn("ManagedBookmarks", BRANDING)
        self.assertNotIn("ManagedBookmarks", KEEPER)

    def test_no_key_is_set_in_two_files(self):
        # Chromium's order for a key set twice is not something to rely on.
        self.assertEqual(set(KEEPER) & set(BRANDING), set())


if __name__ == "__main__":
    unittest.main()
