"""ck-admin-settings: the helper's trust boundary (run in a scratch root, no root and no network tools needed), the
scan parser, and the files that keep the contestant out of the admin's settings."""

import importlib.machinery
import importlib.util
import os
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

BASE = Path(__file__).resolve().parents[1]
ROOTFS = BASE / "image/keeper/rootfs"
HELPER = ROOTFS / "usr/local/sbin/ck-admin-settings-apply"
APP = (ROOTFS / "usr/local/bin/ck-admin-settings").read_text(encoding="utf-8")


def load_helper(root):
    with mock.patch.dict(os.environ, {"CK_ROOT": root}):
        loader = importlib.machinery.SourceFileLoader("ck_apply", str(HELPER))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader("ck_apply", loader))
        loader.exec_module(module)
    return module


class HelperTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="ck-admin-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = self.temp.name
        self.helper = load_helper(self.root)
        self.calls = []
        self.helper.tool = lambda *command: self.calls.append(command) or True

    def test_hostile_names_and_passwords_are_refused_before_anything_is_written(self):
        h = self.helper
        for ssid in ["", "a" * 33, "é" * 17, "x\ny", "x\x00", "x\x7f","\udcff"]:
            with self.assertRaises(h.Refused, msg=repr(ssid)):
                h.valid_ssid(ssid)
        for password in ["", "short", "x" * 64, "a\nb12345678", "pässwörd1", "p" * 64 + "\n"]:
            with self.assertRaises(h.Refused, msg=repr(password)):
                h.valid_password("wpa-psk", password)
        with self.assertRaises(h.Refused):
            h.valid_password("open", "secret123")
        self.assertEqual(h.valid_password("wpa-psk", "p@ss w0rd\\"), "p@ss w0rd\\")
        self.assertEqual(h.valid_password("sae", "0" * 64), "0" * 64)
        for arguments in ([], ["wifi"], ["wifi", "a", "wep"], ["bluetooth", "toggle"], ["reset", "x"], ["format"]):
            with self.assertRaises(h.Refused, msg=repr(arguments)):
                h.main(arguments)
        # Only the lock file may exist: no override, keyfile or temporary file.
        self.assertEqual([p for p in os.listdir(self.root) if p != "run"], [])
        self.assertEqual(os.listdir(f"{self.root}/run"), ["ck-admin-settings.lock"] if os.path.isdir(f"{self.root}/run") else [])

    def test_the_keyfile_is_private_escaped_and_beats_ck_wifi(self):
        h = self.helper
        with mock.patch.object(sys, "stdin", mock.Mock(read=lambda _n: "p@ss w0rd\\\n")):
            self.assertEqual(h.wifi(" Lab\\Net ", "wpa-psk"), 0)
        text = Path(h.KEYFILE).read_text(encoding="utf-8")
        self.assertIn("ssid=\\sLab\\\\Net\\s\n", text)
        self.assertIn("psk=p@ss w0rd\\\\\n", text)
        self.assertIn("autoconnect-priority=100\n", text)
        self.assertEqual(stat.S_IMODE(os.stat(h.KEYFILE).st_mode), 0o600)
        self.assertEqual(stat.S_IMODE(os.stat(h.OVERRIDES).st_mode), 0o700)
        self.assertTrue(Path(h.WIFI_FILE).exists())
        self.assertIn(("nmcli", "connection", "up", "ck-wifi-local"), self.calls)
        self.assertNotIn("w0rd", repr(self.calls), "the password must never reach a command line")

    def test_a_numeric_ssid_is_saved_as_its_bytes(self):
        h = self.helper
        self.assertEqual(h.valid_ssid("12345"), "12345")
        self.assertEqual(h.keyfile_ssid("12345"), "49;50;51;52;53;")
        self.assertEqual(h.keyfile_ssid("Lab"), "Lab")

    def test_every_write_uses_its_own_temporary_file_and_leaves_none_behind(self):
        h = self.helper
        target = f"{h.OVERRIDES}/block_bluetooth"
        names = []
        real = tempfile.mkstemp
        with mock.patch.object(h.tempfile, "mkstemp", side_effect=lambda **k: names.append(1) or real(**k)):
            h.write_private(target, "true\n")
            h.write_private(target, "false\n")
        self.assertEqual(len(names), 2)
        self.assertEqual(os.listdir(h.OVERRIDES), ["block_bluetooth"])
        self.assertEqual(stat.S_IMODE(os.stat(target).st_mode), 0o600)

    def test_reset_fails_closed_when_the_signed_settings_cannot_be_read(self):
        h = self.helper
        h.bluetooth("block")
        Path(h.SIGNED_SETTINGS).parent.mkdir(parents=True)
        Path(h.SIGNED_SETTINGS).write_text("{not json")
        self.calls.clear()
        with self.assertRaises(h.Refused):
            h.reset()
        self.assertEqual(Path(h.BLUETOOTH_FILE).read_text(), "true\n")
        self.assertNotIn(("rfkill", "unblock", "bluetooth"), self.calls)

    def test_reset_reports_a_network_that_did_not_follow(self):
        h = self.helper
        h.tool = lambda *command: command[:4] != ("nmcli", "connection", "up", "ck-wifi")
        self.assertEqual(h.reset(), 0, "signed settings without Wi-Fi: nothing to activate")
        Path(h.SIGNED_KEYFILE).parent.mkdir(parents=True, exist_ok=True)
        Path(h.SIGNED_KEYFILE).write_text("[connection]\nid=ck-wifi\n")
        self.assertEqual(h.reset(), 3)

    def test_a_second_run_waits_until_the_first_has_finished_its_radio_call(self):
        h = self.helper
        events = []
        release = threading.Event()
        inside = threading.Event()

        def slow_tool(*command):
            if command[0] == "rfkill" and not inside.is_set():
                inside.set()
                release.wait(5)
            events.append(command[:2])
            return True

        h.tool = slow_tool
        # Mark the moment the second run reaches the lock, so the check below never depends on how fast it starts.
        real_flock = h.fcntl.flock
        attempts = []
        second_at_lock = threading.Event()

        def spy_flock(descriptor, operation):
            attempts.append(1)
            if len(attempts) == 2:
                second_at_lock.set()
            return real_flock(descriptor, operation)

        first = threading.Thread(target=h.main, args=(["bluetooth", "block"],))
        second = threading.Thread(target=h.main, args=(["bluetooth", "unblock"],))
        try:
            with mock.patch.object(h.fcntl, "flock", spy_flock):
                first.start()
                self.assertTrue(inside.wait(5))
                second.start()
                self.assertTrue(second_at_lock.wait(5))
                second.join(0.3)
                self.assertTrue(second.is_alive(), "the second run must wait for the lock")
                self.assertEqual(Path(h.BLUETOOTH_FILE).read_text(), "true\n")
        finally:
            release.set()
            first.join(5)
            second.join(5)
        self.assertEqual(Path(h.BLUETOOTH_FILE).read_text(), "false\n")
        self.assertEqual(events, [("rfkill", "block"), ("rfkill", "unblock")])

    def test_bluetooth_choice_is_written_and_reset_removes_everything(self):
        h = self.helper
        h.bluetooth("block")
        self.assertEqual(Path(h.BLUETOOTH_FILE).read_text(), "true\n")
        h.bluetooth("unblock")
        self.assertEqual(Path(h.BLUETOOTH_FILE).read_text(), "false\n")
        with mock.patch.object(sys, "stdin", mock.Mock(read=lambda _n: "")):
            h.wifi("Open Net", "open")
        self.calls.clear()
        h.reset()
        self.assertEqual(os.listdir(h.OVERRIDES), [])
        self.assertFalse(Path(h.KEYFILE).exists())
        self.assertIn(("nmcli", "connection", "delete", "ck-wifi-local"), self.calls)
        self.assertIn(("rfkill", "unblock", "bluetooth"), self.calls)
        Path(h.SIGNED_SETTINGS).parent.mkdir(parents=True)
        Path(h.SIGNED_SETTINGS).write_text('{"block_bluetooth": true}')
        self.calls.clear()
        h.reset()
        self.assertIn(("rfkill", "block", "bluetooth"), self.calls)


class AppTests(unittest.TestCase):
    def test_scan_parser_keeps_colons_drops_unsupported_and_orders_by_signal(self):
        stub = mock.MagicMock()
        with mock.patch.dict(sys.modules, {"gi": stub, "gi.repository": stub}):
            namespace = {}
            exec(APP.split("# --- window ---")[0], namespace)  # noqa: S102
        scan = (
            "Cafe\\:Guest:WPA2:40\n:WPA2:90\nCorp:WPA2 802.1X:80\nOld:WEP:70\nOpen:--:20\nSAE:WPA3:60\nBoth:WPA2 WPA3:50\n"
            "Cafe\\:Guest:WPA2:55\n"
        )
        self.assertEqual(
            namespace["parse_scan"](scan),
            [("SAE", "sae", 60), ("Cafe:Guest", "wpa-psk", 55), ("Both", "wpa-psk", 50), ("Open", "open", 20)],
        )

    def test_only_the_admin_is_served_and_polkit_refuses_the_rest(self):
        self.assertIn('getpass.getuser() != "admin"', APP)
        rule = (ROOTFS / "etc/polkit-1/rules.d/56-ck-admin-settings.rules").read_text(encoding="utf-8")
        self.assertIn('subject.isInGroup("admin") ? polkit.Result.YES : polkit.Result.NO', rule)
        self.assertIn("/usr/local/sbin/ck-admin-settings-apply", rule)
        # No launcher for the contestant: the template everyone's desktop is made from must not carry it.
        self.assertFalse(list((ROOTFS / "etc/skel").rglob("*admin-settings*")))
        self.assertFalse(list((ROOTFS / "etc/xdg/autostart").glob("*admin-settings*")))
        self.assertFalse(list((ROOTFS / "usr/share/applications").glob("*dmin*")))

    def test_the_password_is_never_an_argument(self):
        self.assertIn('run(["pkexec", HELPER, *arguments], text)', APP)
        self.assertIn('["wifi", ssid, kind], password if kind != "open" else None', APP)


if __name__ == "__main__":
    unittest.main()
