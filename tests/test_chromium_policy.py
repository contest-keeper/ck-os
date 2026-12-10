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

    def test_no_key_is_set_in_two_files(self):
        # Chromium's order for a key set twice is not something to rely on.
        self.assertEqual(set(KEEPER) & set(BRANDING), set())
        self.assertEqual(BRANDING["ManagedBookmarks"], [{"name": "Documentation", "url": "file:///opt/ck-docs/index.html"}])


if __name__ == "__main__":
    unittest.main()
