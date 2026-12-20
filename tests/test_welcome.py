"""Run ck-welcome in a scratch root with a stub zenity.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/patch/rootfs/usr/local/bin/ck-welcome"
# Logs each window it was asked for (zenity's own stdout carries the answer), then answers like a contestant who
# closes it, or, once, when CK_CLICK is set, who clicks that extra button (prints its label, exits 1).
ZENITY = (
    '#!/bin/sh\necho "== window" >>"$CK_ROOT/windows.log"\n'
    'for a; do case "$a" in --filename=*) cat "${a#--filename=}" >>"$CK_ROOT/windows.log";;'
    ' --extra-button=*|--title=*) echo "$a" >>"$CK_ROOT/args.log";; esac; done; echo >>"$CK_ROOT/args.log"\n'
    'if [ -n "$CK_CLICK" ] && [ ! -e "$CK_ROOT/clicked" ]; then touch "$CK_ROOT/clicked"; echo "$CK_CLICK"; fi\nexit 1\n'
)


class WelcomeTests(unittest.TestCase):
    def run_welcome(
        self, conf, welcome="", notice=None, how_to=False, click="", language=None, refused=None, ck_messages=False
    ):
        with tempfile.TemporaryDirectory(prefix="ck-welcome-test-") as temp:
            base = Path(temp)
            (base / "etc/ck").mkdir(parents=True)
            if conf is not None:
                (base / "etc/ck/recording.conf").write_text(conf)
            (base / "etc/ck/welcome.txt").write_text(welcome)
            if notice is not None:
                (base / "etc/ck/privacy-notice.txt").write_text(notice, encoding="utf-8")
            if refused is not None:
                (base / "run/ck").mkdir(parents=True)
                (base / "run/ck/settings-refused").write_text(refused)
            if language is not None:
                (base / "etc/ck/notice-language").write_text(language)
            (base / "zenity").write_text(ZENITY.replace("\n", '\necho >>"$CK_ROOT/zenity.log"\n', 1))
            (base / "zenity").chmod(0o755)
            if ck_messages:
                stub = base / "usr/local/bin/ck-messages"
                stub.parent.mkdir(parents=True)
                log = '\n[ "$1" = --notice ] || exit 3\necho >>"$CK_ROOT/ck-messages.log"\n'
                stub.write_text(ZENITY.replace("\n", log, 1))
                stub.chmod(0o755)
            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}", CK_ROOT=str(base), CK_CLICK=click)
            args = [str(SCRIPT)] if not how_to else [str(SCRIPT.with_name("ck-privacy")), "--how-to"]
            result = subprocess.run(["bash", *args], env=env, capture_output=True, text=True, encoding="utf-8")
            self.args = (base / "args.log").read_text(encoding="utf-8").split("\n\n")
            self.used = {name: len((base / f"{name}.log").read_text().splitlines()) if (base / f"{name}.log").exists()
                         else 0 for name in ("zenity", "ck-messages")}
            return (base / "windows.log").read_text(encoding="utf-8").split("== window\n")[1:]

    def test_the_privacy_notice_shows_even_with_recording_off_and_no_welcome_text(self):
        windows = self.run_welcome("MODE=off\n")
        self.assertEqual(len(windows), 1)
        self.assertIn("does not record the screen continuously", windows[0])
        self.assertNotIn("NOTĂ DE INFORMARE", windows[0])

    def test_without_settings_the_notice_does_not_claim_a_recording_and_has_no_draft_line(self):
        windows = self.run_welcome(None)
        self.assertIn("does not record the screen continuously", windows[0])
        self.assertNotIn("draft", windows[0])

    def test_a_refused_settings_file_is_shown_before_the_notice(self):
        windows = self.run_welcome("MODE=off\n", refused="The settings for this contest were not applied.\n")
        self.assertEqual(len(windows), 2)
        self.assertIn("were not applied", windows[0])
        self.assertIn("does not record the screen continuously", windows[1])

    def test_the_notice_comes_first_and_says_where_recordings_go(self):
        windows = self.run_welcome("MODE=snapshots\nUPLOAD_STICK=stick-1\n", "Good luck!\n")
        self.assertEqual(len(windows), 2, "closing the notice must not skip the welcome text")
        self.assertIn("records snapshots of the screen during the contest. The recordings are uploaded", windows[0])
        self.assertEqual(windows[1], "Good luck!\n")

    def test_the_organisation_notice_follows_the_built_in_one_at_login_and_in_how_to(self):
        notice = "Organiser privacy notice\nA <tag> & a second line.\n"
        for how_to in (False, True):
            windows = self.run_welcome("MODE=video\n", notice=notice, how_to=how_to)
            self.assertEqual(len(windows), 1)
            self.assertIn("records video of the screen", windows[0])
            self.assertTrue(windows[0].endswith(notice), "the organiser text follows, as plain text")

    def test_one_language_at_a_time_english_first(self):
        windows = self.run_welcome("MODE=off\n")
        self.assertEqual(len(windows), 1)
        self.assertIn("PRIVACY NOTICE", windows[0])
        self.assertNotIn("NOTĂ DE INFORMARE", windows[0])

    def test_the_configured_language_is_shown_first_with_a_button_back_to_english(self):
        windows = self.run_welcome("MODE=off\n", language="ro\n")
        self.assertEqual(len(windows), 1)
        self.assertIn("NOTĂ DE INFORMARE", windows[0])
        self.assertNotIn("PRIVACY NOTICE", windows[0])
        self.assertIn("--extra-button=English", self.args[0])
        windows = self.run_welcome("MODE=off\n", language="ro\n", how_to=True)
        self.assertIn("Cum se folosește", self.args[0])
        self.assertIn("Deschide VSCodium", windows[0])

    def test_a_language_the_stick_has_no_text_for_or_a_bad_code_leaves_english_first(self):
        for language in ("de\n", "", "\n", "RO\n", "ro/../x\n", "romanian\n", "en\n"):
            with self.subTest(language):
                windows = self.run_welcome("MODE=off\n", language=language)
                self.assertIn("PRIVACY NOTICE", windows[0])
                self.assertNotIn("NOTĂ DE INFORMARE", windows[0])

    def test_a_button_per_other_language_reopens_the_window_in_it(self):
        windows = self.run_welcome("MODE=off\n", click="Română")
        self.assertEqual(len(windows), 2)
        self.assertIn("--extra-button=Română", self.args[0])
        self.assertNotIn("--extra-button=English", self.args[0])
        self.assertIn("PRIVACY NOTICE", windows[0])
        self.assertIn("--extra-button=English", self.args[1])
        self.assertIn("NOTĂ DE INFORMARE", windows[1])
        self.assertNotIn("PRIVACY NOTICE", windows[1])

    def test_a_hostile_dialog_answer_only_closes_the_window(self):
        for label in ("Nope", "$(touch pwned)", "`touch pwned`; rm -rf /", "x\nRomână", "--help"):
            with self.subTest(label):
                self.assertEqual(len(self.run_welcome("MODE=off\n", click=label)), 1)

    def test_how_to_shows_one_language_with_its_own_title(self):
        windows = self.run_welcome("MODE=off\n", how_to=True, click="Română")
        self.assertIn("--title=How to", self.args[0])
        self.assertIn("Use the menu", windows[0])
        self.assertNotIn("Deschide VSCodium", windows[0])
        self.assertIn("--title=Cum se folosește", self.args[1])
        self.assertIn("Deschide VSCodium", windows[1])
        self.assertNotIn("Use the menu", windows[1])

    def test_every_window_opens_in_ck_messages_when_the_stick_has_it(self):
        # ck-messages --notice is the GTK 3 window that replaces zenity 4 to save memory.
        windows = self.run_welcome("MODE=off\n", "Good luck!\n", refused="Not applied.\n", ck_messages=True)
        self.assertEqual(len(windows), 3, "refused settings, notice, welcome text")
        self.assertEqual(self.used, {"zenity": 0, "ck-messages": 3})


if __name__ == "__main__":
    unittest.main()
