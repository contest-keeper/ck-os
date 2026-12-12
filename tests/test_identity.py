"""Run ck-identity against a fake agent socket and a stub zenity.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
"""

import json
import os
import socket
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/patch/rootfs/usr/local/bin/ck-identity"
# Logs what it was asked for and answers with the next line of the answers file; the entry window is the only one
# that returns text.
ZENITY = """#!/bin/sh
echo "$*" >> "$CK_LOG"
case "$1" in --entry) line=$(head -n 1 "$CK_ANSWERS"); sed -i 1d "$CK_ANSWERS"; echo "$line";; esac
exit 0
"""


class IdentityTests(unittest.TestCase):
    def run_identity(self, mode, answers, user="contestant", serve=True, uplink="ActiveState=active", tries="1"):
        with tempfile.TemporaryDirectory(prefix="ck-id-") as temp:
            base = Path(temp)
            (base / "run/ck-messages").mkdir(parents=True)
            (base / "zenity").write_text(ZENITY)
            (base / "zenity").chmod(0o755)
            (base / "systemctl").write_text(f"#!/bin/sh\nprintf '%s\\n' {uplink}\n")
            (base / "systemctl").chmod(0o755)
            (base / "answers").write_text("".join(a + "\n" for a in answers))
            received = []
            if serve:
                listener = socket.socket(socket.AF_UNIX)
                listener.bind(str(base / "run/ck-messages/socket"))
                listener.listen(5)

                def desk():
                    open_question = mode != "none"
                    while True:
                        try:
                            link, _ = listener.accept()
                        except OSError:
                            return
                        with link:
                            request = json.loads(link.makefile("rb").read())
                            received.append(request)
                            error = None
                            if "identity" in request:
                                if request["identity"] == "bad":
                                    error = "Write 1 to 64 characters."
                                else:
                                    open_question = False
                            asked = mode if open_question else "none"
                            link.sendall(json.dumps({"ask_identity": asked, "error": error, "messages": []}).encode())

                threading.Thread(target=desk, daemon=True).start()
            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}", CK_ROOT=str(base), CK_USER=user,
                       CK_LOG=str(base / "log"), CK_ANSWERS=str(base / "answers"), CK_TRIES=tries)
            result = subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=30)
            if serve:
                listener.close()
            log = (base / "log").read_text() if (base / "log").exists() else ""
            return result, log, received

    def test_a_refused_name_is_asked_again_and_the_session_goes_on_after_the_good_one(self):
        result, log, received = self.run_identity("name", ["bad", "Ana Pop"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(log.count("--entry"), 2)
        self.assertEqual(log.count("--error"), 1, "the contestant is told why the first name was refused")
        self.assertIn("Type your name", log)
        self.assertIn({"identity": "Ana Pop", "identity_mode": "name"}, received)

    def test_an_empty_entry_does_not_end_the_question(self):
        result, log, received = self.run_identity("name", ["", "Ana Pop"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(log.count("--entry"), 2, "the empty entry must ask again")
        self.assertEqual(received[-1], {"identity": "Ana Pop", "identity_mode": "name"})

    def test_the_team_question_names_the_team(self):
        _, log, _ = self.run_identity("team", ["The Segfaults"])
        self.assertIn("Type your team name", log)

    def test_nothing_is_asked_when_no_name_is_required_or_for_other_accounts_or_without_an_agent(self):
        for mode, user, serve in (("none", "contestant", True), ("name", "admin", True), ("name", "contestant", False)):
            with self.subTest(mode=mode, user=user, serve=serve):
                result, log, _ = self.run_identity(mode, ["x"], user=user, serve=serve)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(log, "")

    def test_the_session_hook_waits_for_the_script(self):
        hook = (SCRIPT.parents[3] / "etc/X11/Xsession.d/30ck-identity").read_text()
        self.assertIn("/usr/local/bin/ck-identity", hook)
        self.assertNotIn("&", hook, "a background start would let the desktop appear first")

    def test_the_desktop_does_not_wait_for_an_agent_that_ended_by_itself(self):
        # 30 tries would take a minute; the run itself is stopped after 30 s.
        result, log, _ = self.run_identity("name", [], serve=False, tries="30",
                                           uplink="ActiveState=inactive ExecMainCode=1 ExecMainStatus=0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(log, "")

    def test_mode_change_mid_prompt_updates_dialog_and_mode_field(self):
        with tempfile.TemporaryDirectory(prefix="ck-id-switch-") as temp:
            base = Path(temp)
            (base / "run/ck-messages").mkdir(parents=True)
            (base / "zenity").write_text(ZENITY)
            (base / "zenity").chmod(0o755)
            (base / "systemctl").write_text("#!/bin/sh\necho ActiveState=active\n")
            (base / "systemctl").chmod(0o755)
            (base / "answers").write_text("Ana Pop\nThe Segfaults\n")
            received = []
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(str(base / "run/ck-messages/socket"))
            listener.listen(5)

            def desk():
                current_mode = "name"
                while True:
                    try:
                        link, _ = listener.accept()
                    except OSError:
                        return
                    with link:
                        request = json.loads(link.makefile("rb").read())
                        received.append(request)
                        error = None
                        if "identity" not in request:
                            # Flip mode while the personal-name prompt is open.
                            asked = current_mode
                            current_mode = "team"
                        elif request.get("identity_mode") != current_mode:
                            error = "The question changed. Check the prompt and try again."
                            asked = current_mode
                        else:
                            asked = "none"
                        link.sendall(json.dumps({"ask_identity": asked, "error": error, "messages": []}).encode())

            threading.Thread(target=desk, daemon=True).start()
            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}", CK_ROOT=str(base), CK_USER="contestant",
                       CK_LOG=str(base / "log"), CK_ANSWERS=str(base / "answers"), CK_TRIES="1")
            result = subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=30)
            listener.close()
            log = (base / "log").read_text() if (base / "log").exists() else ""
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(received[1], {"identity": "Ana Pop", "identity_mode": "name"})
            self.assertEqual(received[2], {"identity": "The Segfaults", "identity_mode": "team"})
            self.assertIn("Type your team name", log)
            self.assertIn("The question changed.", log)

    def test_mode_turned_off_mid_prompt_exits_after_nonempty_submit(self):
        with tempfile.TemporaryDirectory(prefix="ck-id-off-") as temp:
            base = Path(temp)
            (base / "run/ck-messages").mkdir(parents=True)
            (base / "zenity").write_text(ZENITY)
            (base / "zenity").chmod(0o755)
            (base / "systemctl").write_text("#!/bin/sh\necho ActiveState=active\n")
            (base / "systemctl").chmod(0o755)
            (base / "answers").write_text("Ana Pop\n")
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(str(base / "run/ck-messages/socket"))
            listener.listen(5)

            def desk():
                while True:
                    try:
                        link, _ = listener.accept()
                    except OSError:
                        return
                    with link:
                        request = json.loads(link.makefile("rb").read())
                        if "identity" not in request:
                            reply = {"ask_identity": "name", "error": None, "messages": []}
                        else:
                            reply = {
                                "ask_identity": "none",
                                "error": "This computer is not asking for a name.",
                                "messages": [],
                            }
                        link.sendall(json.dumps(reply).encode())

            threading.Thread(target=desk, daemon=True).start()
            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}", CK_ROOT=str(base), CK_USER="contestant",
                       CK_LOG=str(base / "log"), CK_ANSWERS=str(base / "answers"), CK_TRIES="1")
            result = subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=30)
            listener.close()
            log = (base / "log").read_text() if (base / "log").exists() else ""
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(log.count("--entry"), 1)

    def test_an_agent_a_team_reset_stopped_is_still_waited_for(self):
        started = time.monotonic()
        result, _, _ = self.run_identity("name", [], serve=False, tries="2",
                                         uplink="ActiveState=inactive ExecMainCode=2 ExecMainStatus=15")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertGreaterEqual(time.monotonic() - started, 3.5, "both tries must be waited out")


if __name__ == "__main__":
    unittest.main()
