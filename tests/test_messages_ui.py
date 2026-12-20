import re
import runpy
import sys
import tempfile
from pathlib import Path
import unittest
from unittest import mock
from xml.etree import ElementTree

BASE = Path(__file__).resolve().parents[1]
ROOTFS = BASE / "image/keeper/rootfs"
SCRIPT = (ROOTFS / "usr/local/bin/ck-messages").read_text(encoding="utf-8")


class MessagesWindowTests(unittest.TestCase):
    def test_an_organiser_message_does_not_open_the_window_by_itself(self):
        body = SCRIPT.split("def show_history", 1)[1].split("def show(self", 1)[0]
        self.assertNotIn("self.open()", body, "the window must open only when the contestant asks for it")
        self.assertIn("self.notify(", body)

    def test_the_notification_opens_the_window_and_carries_no_message_text(self):
        notify = SCRIPT.split("def notify", 1)[1].split("def seen", 1)[0]
        self.assertIn('set_default_action("app.show")', notify)
        self.assertNotIn("message[", notify, "message text in a notification would be read as markup")

    def test_the_window_and_the_launchers_use_the_bundled_icon(self):
        icon = ROOTFS / "usr/share/icons/hicolor/scalable/apps/ck-messages.svg"
        self.assertEqual(ElementTree.parse(icon).getroot().tag, "{http://www.w3.org/2000/svg}svg")
        self.assertIn('set_icon_name("ck-messages")', SCRIPT)
        for name in (
            "etc/skel/Desktop/ck-messages.desktop",
            "usr/share/applications/dev.contestkeeper.Messages.desktop",
            "etc/xdg/autostart/ck-messages.desktop",
        ):
            text = (ROOTFS / name).read_text(encoding="utf-8")
            self.assertRegex(text, r"(?m)^Icon=ck-messages$", name)

    def test_the_window_no_longer_asks_for_names(self):
        # The name is asked before the desktop by ck-identity, never again in this window.
        self.assertNotIn("ask_team", SCRIPT)
        self.assertNotIn("put_off", SCRIPT)

    def test_a_hostile_notice_file_is_refused_or_shown_as_plain_text(self):
        gi = mock.MagicMock()  # no GTK on the test host
        with mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": gi.repository}):
            notice = runpy.run_path(str(ROOTFS / "usr/local/bin/ck-messages"))["notice"]
        gi.repository.Gtk.Dialog.return_value.run.return_value = -4  # closed
        buffer = gi.repository.Gtk.TextView.return_value.get_buffer.return_value
        with tempfile.TemporaryDirectory() as temp, mock.patch("sys.stderr"):
            self.assertEqual(notice(["--filename", temp]), 1, "a folder")
            self.assertEqual(notice(["--filename", f"{temp}/missing"]), 1)
            buffer.set_text.assert_not_called()
            for raw in (b"", b"\xff\xfe\x00<b>&\xc3", b"<span>" * 100_000):
                (Path(temp) / "text").write_bytes(raw)
                notice(["--filename", f"{temp}/text"])
                buffer.set_text.assert_called_with(raw.decode("utf-8", errors="replace"))


if __name__ == "__main__":
    unittest.main()
