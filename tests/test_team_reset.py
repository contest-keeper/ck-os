"""Run ck-team-reset in a scratch root with stub system tools.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
Every command that would change the machine is a stub that logs its call (CK_CALLS). This does not replace
the booted check CK37 and CK38 in tools/qemu-smoke.
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/usr/local/sbin/ck-team-reset"
LOG = '#!/bin/sh\necho "$(basename "$0") $*" >>"$CK_CALLS"\n'
STUBS = {
    # id knows the account only while CK_ACCOUNT is set.
    "id": '#!/bin/sh\n[ -n "$CK_ACCOUNT" ] || exit 1\n[ "$1" = -nG ] && echo contestant nopasswdlogin || echo 1000\n',
    "pgrep": "#!/bin/sh\nexit 1\n",  # no process of the account is left
    "ipcs": '#!/bin/sh\nprintf "shmid perms cuid cgid uid gid\n7 600 contestant x contestant x\n8 600 root x root x\n"\n',
    "sleep": "#!/bin/sh\n",
}
for name in ("systemctl", "loginctl", "pkill", "userdel", "useradd", "passwd", "gpasswd", "chage", "ipcrm", "chmod", "sync", "ck-quota"):
    STUBS[name] = LOG
# Nothing is active unless a test says so (3 is systemctl's "inactive").
STUBS["systemctl"] = LOG + '[ "$1" != is-active ] || { echo inactive; exit 3; }\n'
STUBS["userdel"] = LOG + '[ -z "$CK_USERDEL_FAIL" ] || exit 4\n'  # exits 4 when a test asks
# mv is logged and then really done, so the order of the rename and the syncs can be checked.
STUBS["mv"] = LOG + 'exec /bin/mv "$@"\n'


class TeamResetTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="ck-reset-test-")
        self.addCleanup(self.temp.cleanup)
        base = Path(self.temp.name)
        self.root = base / "root"
        for folder in ("etc/ck", "run/ck-screen", "home/contestant", "tmp", "var/tmp", "dev/shm", "dev/mqueue",
                       "var/spool/cron/crontabs", "var/lib/systemd/linger"):
            (self.root / folder).mkdir(parents=True)
        self.bin = base / "bin"
        self.bin.mkdir()
        for name, text in STUBS.items():
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        self.calls = base / "calls.log"
        self.calls.write_text("")

    def run_reset(self, account=True, **extra):
        env = dict(os.environ, **extra, PATH=f"{self.bin}:{os.environ['PATH']}", CK_ROOT=str(self.root),
                   CK_CALLS=str(self.calls), CK_ACCOUNT="yes" if account else "")
        return subprocess.run(["bash", str(SCRIPT)], env=env, cwd=self.root, capture_output=True, text=True)

    def calls_text(self):
        return self.calls.read_text()

    def test_the_disk_limit_is_worked_out_again_after_the_new_account_exists(self):
        self.assertEqual(self.run_reset().returncode, 0)
        calls = self.calls_text().splitlines()
        useradd = next(i for i, line in enumerate(calls) if line.startswith("useradd"))
        self.assertIn("ck-quota", [line.strip() for line in calls[useradd + 1:]])

    def test_a_failed_quota_run_does_not_stop_the_reset(self):
        (self.bin / "ck-quota").write_text("#!/bin/sh\nexit 1\n")
        result = self.run_reset()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("ck-quota ended with status", result.stderr)

    def test_a_reset_during_a_hub_lock_ends_the_lock(self):
        marker = self.root / "run/ck-screen/session"
        marker.write_text("c2\n")
        result = self.run_reset()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(marker.exists(), "the lock marker stayed, so the new session would be refused")
        self.assertIn("systemctl thaw user-1000.slice", self.calls_text())

    def test_the_new_account_still_signs_in_without_a_password(self):
        result = self.run_reset()
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls_text()
        self.assertIn("useradd --uid 1000 --create-home --shell /bin/bash --groups nopasswdlogin contestant", calls)
        # Out of the group before the session ends, or the sign-in screen would let the old account back in mid-reset.
        self.assertLess(calls.index("gpasswd --delete contestant nopasswdlogin"), calls.index("loginctl terminate-user"))

    def test_a_reset_that_cannot_shut_the_old_account_out_keeps_the_hub_lock(self):
        marker = self.root / "run/ck-screen/session"
        marker.write_text("c2\n")
        (self.bin / "gpasswd").write_text("#!/bin/sh\nexit 1\n")
        result = self.run_reset()
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(marker.exists(), "the lock was lifted although the old account can still sign in")
        self.assertNotIn("userdel", self.calls_text())
        self.assertIn("systemctl start ck-uplink.service", self.calls_text(),
                      "the agent stayed stopped after a failed reset")

    def test_a_reset_stops_before_any_change_when_the_agent_state_is_unknown(self):
        # An error from is-active with no state text is not "stopped".
        (self.bin / "systemctl").write_text(LOG + '[ "$1" != is-active ] || exit 4'+chr(92)+'n')
        result = self.run_reset()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("userdel", self.calls_text())

    def test_a_reset_stops_before_any_change_when_the_agent_keeps_running(self):
        marker = self.root / "run/ck-screen/session"
        marker.write_text("c2\n")
        (self.bin / "systemctl").write_text(LOG)  # is-active succeeds: the stop did not work
        result = self.run_reset()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("still running", result.stderr)
        self.assertTrue(marker.exists())
        self.assertNotIn("userdel", self.calls_text())
        self.assertNotIn("gpasswd", self.calls_text())

    def test_a_failed_userdel_is_said_and_the_cleanup_still_runs(self):
        leftover = self.root / "home/contestant/file"
        leftover.write_text("x")
        result = self.run_reset(CK_USERDEL_FAIL="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("userdel contestant ended with status 4", result.stderr)
        self.assertFalse(leftover.exists())
        self.assertNotIn("userdel", self.run_reset().stderr)

    def test_a_reset_removes_what_userdel_leaves_for_the_next_team(self):
        crontab = self.root / "var/spool/cron/crontabs/contestant"
        linger = self.root / "var/lib/systemd/linger/contestant"
        crontab.write_text("* * * * * x\n")
        linger.write_text("")
        history = self.root / "var/lib/ck/messages/history.json"
        history.parent.mkdir(parents=True)
        history.write_text("[]")
        team = history.with_name("team")
        team.write_text("Old team")
        person = history.with_name("person")
        person.write_text("Old person")
        identity = history.with_name("identity")
        identity.write_text("name" + chr(10) + "Old person")
        identity_pending = history.with_name("identity.pending")
        identity_pending.write_text("name" + chr(10) + "Old person")
        runs = self.root / "var/lib/ck/netlog/vjudge-runs"
        runs.parent.mkdir(parents=True)
        runs.write_text("111" + chr(10))
        # The cleanup must name its files exactly: an unrelated file in the working directory stays.
        (self.root / "n").write_text("keep")
        result = self.run_reset()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(crontab.exists())
        self.assertFalse(runs.exists(), "the next team could open this team's solutions unflagged")
        self.assertFalse(linger.exists())
        self.assertFalse(history.exists(), "the next team would read these messages")
        self.assertFalse(team.exists(), "the next team would not be asked for its name")
        self.assertFalse(person.exists(), "the next team would see the old contestant's name")
        self.assertFalse(identity.exists(), "the next contestant would not be asked for a name")
        self.assertFalse(identity_pending.exists(), "pending identity marker stayed behind")
        self.assertTrue((self.root / "n").exists())
        calls = self.calls_text()
        self.assertLess(calls.index("systemctl stop ck-uplink.service"), calls.index("userdel"),
                        "the agent kept writing the history while it was removed")
        self.assertLess(calls.index("useradd"), calls.index("systemctl start ck-uplink.service"),
                        "the agent started without the contestant group, so its messages socket is root only")
        self.assertIn("ipcrm -m 7", calls)
        self.assertNotIn("ipcrm -m 8", calls, "another account's shared memory was removed")

    def test_a_reset_wipes_recordings_events_and_proxy_logs_but_not_the_counter(self):
        files = {}
        for name in ("var/lib/ck/recordings/upload-ready/a/x.mkv", "var/lib/ck/queue/event-000000000001.json",
                     "var/lib/ck/queue/event-000000000002.sent", "var/lib/ck/queue/event-000000000003.refused",
                     "var/lib/ck/queue/state.json", "var/lib/ck/queue/.lock", "var/log/squid/access.log",
                     "var/log/squid/access.log.1", "var/log/squid/cache.log", "var/log/squid/access.log-20261210"):
            files[name] = self.root / name
            files[name].parent.mkdir(parents=True, exist_ok=True)
            files[name].write_text("secret")
        result = self.run_reset()
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in ("var/lib/ck/recordings/upload-ready/a/x.mkv", "var/lib/ck/queue/event-000000000001.json",
                     "var/lib/ck/queue/event-000000000002.sent", "var/lib/ck/queue/event-000000000003.refused",
                     "var/log/squid/access.log.1", "var/log/squid/access.log-20261210"):
            self.assertFalse(files[name].exists(), name)
        for name in ("var/lib/ck/queue/state.json", "var/lib/ck/queue/.lock"):
            self.assertTrue(files[name].exists(), name)
        for name in ("var/log/squid/access.log", "var/log/squid/cache.log"):
            self.assertEqual(files[name].read_text(), "", name)
        calls = self.calls_text()
        self.assertLess(calls.index("systemctl stop ck-recorder.service"), calls.index("userdel"))
        self.assertLess(calls.index("useradd"), calls.index("systemctl start ck-uplink.service ck-recorder.service ck-recording-upload.timer"))

    def test_a_reset_after_a_power_cut_between_userdel_and_useradd_still_makes_the_account(self):
        first = self.run_reset()  # saves the uid
        self.assertEqual(first.returncode, 0, first.stderr)
        self.calls.write_text("")
        again = self.run_reset(account=False)  # the account is gone, as after the power cut
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertIn("useradd --uid 1000", self.calls_text())

    def test_the_saved_uid_is_synced_to_disk_before_the_account_is_deleted(self):
        self.assertEqual(self.run_reset().returncode, 0)
        calls = self.calls_text().splitlines()
        syncs = [i for i, call in enumerate(calls) if call.startswith("sync ")]
        rename = next(i for i, call in enumerate(calls) if call.startswith("mv "))
        userdel = calls.index(next(call for call in calls if call.startswith("userdel")))
        self.assertEqual(len(syncs), 2, calls)
        self.assertLess(syncs[0], rename, "the file was not synced before the rename")
        self.assertLess(rename, syncs[1], "the rename was not synced after it")
        self.assertLess(syncs[1], userdel, "the account was deleted before the rename reached the disk")

    def test_a_saved_uid_that_is_not_a_number_is_refused(self):
        for text in ("abc\n", "1000; rm -rf /\n", "", "-1\n"):
            with self.subTest(text):
                (self.root / "etc/ck/contestant-uid").write_text(text)
                result = self.run_reset(account=False)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("does not hold a uid", result.stderr)
                self.assertNotIn("useradd", self.calls_text())

    def test_without_account_and_without_saved_uid_it_stops_with_a_message(self):
        result = self.run_reset(account=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("uid was not saved", result.stderr)


if __name__ == "__main__":
    unittest.main()
