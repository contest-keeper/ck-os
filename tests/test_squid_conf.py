"""The Squid rules that keep a contestant to allowed names on web ports. Squid itself is not run here (the qemu
smoke does that); this checks the numeric-host pattern and the order of the rules that depend on it."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "image"
CONF = (ROOT / "keeper/rootfs/etc/squid/squid.conf").read_text(encoding="utf-8")
CAPTURE = (ROOT / "patch/rootfs/etc/squid/ck-capture.conf").read_text(encoding="utf-8")


def numeric_host():
    match = re.search(r"^acl numeric_host url_regex -i (\S+)$", CONF, re.M)
    assert match, "numeric_host acl is gone"
    return re.compile(match.group(1), re.I)


class SquidConfTests(unittest.TestCase):
    def test_bare_addresses_match_and_names_do_not(self):
        rx = numeric_host()
        for url in ["93.184.216.34:443", "http://93.184.216.34/x", "[2001:db8::1]:443", "https://[::1]/",
                    "2130706433", "http://0x7f000001/", "http://0x7f.0.0.1:80/", "10.1:443"]:
            self.assertTrue(rx.search(url), url)
        for url in ["example.com:443", "http://123.example.com/", "https://1.2.3.4.example.org/", "codeforces.com:443",
                    "http://a1.com/9.9.9.9"]:
            self.assertFalse(rx.search(url), url)

    def test_refusals_come_before_the_allow_rule(self):
        lines = [line for line in CONF.splitlines() if line.startswith("http_access")]
        allow = lines.index("http_access allow allowed_domains")
        for rule in ["http_access deny !Safe_ports", "http_access deny CONNECT !SSL_ports",
                     "http_access deny numeric_host"]:
            self.assertLess(lines.index(rule), allow, rule)
        self.assertIn("acl Safe_ports port 80 443", CONF)
        self.assertIn("ssl_bump terminate numeric_host", CONF)

    def test_the_access_log_keeps_no_headers_and_no_query_strings(self):
        for line in ("log_mime_hdrs off", "strip_query_terms on"):
            self.assertIn(line + "\n", CAPTURE)
        self.assertNotRegex(CONF, r"(?m)^\s*logformat\b")
        # The one custom format adds only the three Sec-Fetch headers and no other header code.
        formats = re.findall(r"(?m)^logformat .*$", CAPTURE)
        self.assertEqual(len(formats), 1)
        # Every header directive, request (%>h) or response (%<h), with or without a name, must be one of the three.
        self.assertEqual(sorted(re.findall(r"%[^\s%]*[<>]h", formats[0])),
                         ["%{Sec-Fetch-Dest}>h", "%{Sec-Fetch-Mode}>h", "%{Sec-Fetch-User}>h"])

        self.assertIn("access_log stdio:/var/log/squid/access.log ck_fetch\n", CAPTURE)

    def test_the_journal_is_capped(self):
        journald = (ROOT / "patch/rootfs/etc/systemd/journald.conf.d/10-ck.conf").read_text(encoding="utf-8")
        self.assertRegex(journald, r"(?m)^SystemMaxUse=\d+M$")
        self.assertRegex(journald, r"(?m)^RuntimeMaxUse=\d+M$")

    def test_squid_logs_are_on_a_tmpfs_that_squid_and_capture_wait_for(self):
        units = ROOT / "patch/rootfs/etc/systemd/system"
        mount = (units / "var-log-squid.mount").read_text(encoding="utf-8")
        self.assertIn("Where=/var/log/squid\n", mount)
        self.assertIn("Type=tmpfs\n", mount)
        self.assertRegex(mount, r"(?m)^Options=.*\bsize=\d+M\b")
        for unit in ("squid.service.d/30-logs-in-ram.conf", "ck-capture.service"):
            self.assertIn("RequiresMountsFor=/var/log/squid\n", (units / unit).read_text(encoding="utf-8"), unit)

    def test_only_the_cloudflare_challenge_skips_capture(self):
        self.assertIn("acl ck_cloudflare dstdomain challenges.cloudflare.com\n", CAPTURE)
        self.assertIn("acl ck_cdn_cgi urlpath_regex ^/cdn-cgi/challenge-platform/\n", CAPTURE)
        match = re.search(r"^acl ck_dotdot urlpath_regex -i (\S+)$", CAPTURE, re.M)
        assert match, "ck_dotdot acl is missing"
        rx = re.compile(match.group(1), re.I)
        for path in [
            "/cdn-cgi/challenge-platform/../../contest/submit/871412/C",
            "/cdn-cgi/challenge-platform/%2e%2e/solution/data/333",
            "/cdn-cgi/challenge-platform/%2E%2E/contest/871412",
        ]:
            self.assertTrue(rx.search(path), path)
        lines = [line for line in CAPTURE.splitlines() if line.startswith("adaptation_access ")]
        for svc in ("ck_req", "ck_resp"):
            self.assertLess(
                lines.index(f"adaptation_access {svc} allow allowed_domains ck_dotdot"),
                lines.index(f"adaptation_access {svc} deny ck_cdn_cgi"),
            )


if __name__ == "__main__":
    unittest.main()
