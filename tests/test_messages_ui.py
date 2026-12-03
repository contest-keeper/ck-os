import re
from pathlib import Path
import unittest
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

    def test_a_notification_click_asks_a_dismissed_naming_question_again(self):
        show = SCRIPT.split("def show(self", 1)[1].split("def notify", 1)[0]
        self.assertIn("self.put_off = False", show)
        self.assertIn('connect("activate", self.show)', SCRIPT)

    def test_the_names_dialog_asks_for_both_names(self):
        self.assertIsNotNone(re.search(r'"team": team_name, "person": person_name', SCRIPT))


if __name__ == "__main__":
    unittest.main()
