"""The contestant guides that tools/build-docs packs: each is one offline page with a manifest description."""

import re
import unittest
from pathlib import Path

GUIDES = Path(__file__).resolve().parents[1] / "tools/guides"


class GuideTests(unittest.TestCase):
    def test_every_build_docs_guide_exists_and_every_guide_is_listed(self):
        script = (GUIDES.parent / "build-docs").read_text(encoding="utf-8")
        listed = set(re.findall(r'\("([a-z-]+\.html)", "[a-z-]+", \[', script))
        self.assertEqual(listed, {path.name for path in GUIDES.glob("*.html")})
        self.assertTrue(listed)

    def test_a_guide_has_a_title_and_a_description_and_needs_nothing_outside(self):
        for path in GUIDES.glob("*.html"):
            text = path.read_text(encoding="utf-8")
            with self.subTest(guide=path.name):
                self.assertRegex(text, r"<title>[^<]+</title>")
                self.assertRegex(text, r'<meta name="description" content="[^"]{10,200}">')
                # The stick has no internet, and a contestant page must not run code.
                self.assertNotRegex(text, r"(?i)<script|<iframe|<link|\son\w+=|javascript:")
                self.assertNotRegex(text, r"(?i)(?:src|href)\s*=\s*[\"']?(?:[a-z]+:)?//")


if __name__ == "__main__":
    unittest.main()
