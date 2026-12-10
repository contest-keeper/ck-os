"""Exercise the recorder hand-off with a controlled encoder."""

import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import unittest


RECORDER = (Path(__file__).resolve().parents[1]
            / "image/patch/rootfs/usr/local/bin/ck-recorder")

ENCODER = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys
import time

work = Path(os.environ["CK_TEST_CAPTURE"])
args = work / "args.json"
if args.exists():
    while True:
        time.sleep(1)
output = Path(sys.argv[-1])
if sys.argv[-1] == "pipe:1":
    sys.stdout.buffer.write(b"recording")
    sys.stdout.buffer.flush()
elif "-atomic_writing" not in sys.argv and "-strftime" not in sys.argv:
    output.write_bytes(b"recording")
args.write_text(json.dumps(sys.argv[1:]))
while not (work / "finished").exists():
    time.sleep(.01)
sys.exit(int(os.environ["CK_TEST_ENCODER_STATUS"]))
'''


class RecorderHandoffTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="ck-recorder-test-")
        self.addCleanup(self.tmp.cleanup)
        self.work = Path(self.tmp.name)
        self.folder = self.work / "recordings"
        self.pending = self.folder / "upload-ready" / "test-stick"
        self.config = self.work / "recording.conf"
        self.recorder = self.work / "ck-recorder"
        self.recorder.write_text(
            RECORDER.read_text()
            .replace("/etc/ck/recording.conf", str(self.config))
            .replace("/var/lib/ck/recordings", str(self.folder))
            .replace("/run/ck-recorder/state", str(self.work / "state"))
            .replace("/usr/local/bin/ck-agent", str(self.work / "ck-agent"))
            .replace("PROVE_S=5", "PROVE_S=1")
        )
        self.tool("xdpyinfo", "#!/bin/sh\nprintf 'dimensions: 800x600\\n'\n")
        self.tool("ffmpeg", ENCODER)
        self.tool(
            "ck-agent",
            "#!/bin/sh\n"
            "test \"$*\" = 'encrypt-recording --recipient test-recipient' || exit 1\n"
            "printf 'age-fixture'\n"
            "test \"$(cat)\" = recording || exit 1\n"
            "test ! -e \"$CK_TEST_CAPTURE/encryption-fails\"\n",
        )

    def tool(self, name, source):
        path = self.work / name
        path.write_text(source)
        path.chmod(0o755)

    def wait_for(self, condition, timeout=5):
        until = time.monotonic() + timeout
        while time.monotonic() < until:
            if condition():
                return
            time.sleep(.02)
        self.fail("recorder hand-off did not reach the expected state")

    def start(self, mode, upload=False, status=0, encrypt=False, allow_plaintext=True):
        settings = f"MODE={mode}\nSTART_DELAY=0\nMIN_FREE_MB=0\n"
        if upload:
            settings += "UPLOAD_STICK=test-stick\n"
        if encrypt:
            settings += "DATA_RECIPIENT=test-recipient\n"
        elif allow_plaintext:
            settings += "ALLOW_PLAINTEXT=1\n"
        self.config.write_text(settings)
        process = subprocess.Popen(
            ["bash", self.recorder], start_new_session=True,
            env=dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}",
                     CK_TEST_ENCODER_STATUS=str(status), CK_TEST_CAPTURE=str(self.work)),
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )

        def stop():
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait(timeout=5)

        self.addCleanup(stop)
        self.process = process
        args_file = self.work / "args.json"
        self.wait_for(lambda: args_file.exists() and args_file.stat().st_size > 0)
        return json.loads(args_file.read_text())

    def test_without_a_recipient_or_the_allowance_nothing_is_written_in_the_clear(self):
        self.folder.mkdir(parents=True)
        legacy = self.folder / ".capturing.mkv"
        legacy.write_bytes(b"old plaintext")
        self.config.write_text("MODE=low\nSTART_DELAY=0\nMIN_FREE_MB=0\nUPLOAD_STICK=test-stick\n")
        done = subprocess.run(
            ["bash", self.recorder], timeout=10, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env=dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}", CK_TEST_CAPTURE=str(self.work),
                     CK_TEST_ENCODER_STATUS="0"))
        self.assertEqual(done.returncode, 0, "a refusal must not make systemd restart it in a loop")
        found = [p for p in self.folder.rglob("*") if p.is_file() and p.suffix in (".mkv", ".jpg")]
        self.assertEqual(found, [legacy], "only the old segment, left where it was")
        self.assertFalse((self.work / "args.json").exists(), "the encoder must not start")
        self.assertEqual((self.work / "state").read_text().strip(), "refused")

    def test_video_is_only_queued_once_the_encoder_closes_it(self):
        args = self.start("low", upload=True)
        active = Path(args[-1])
        self.assertTrue(active.exists())
        self.assertEqual(list(self.pending.glob("*.mkv")), [])
        state = self.work / "state"
        self.assertNotEqual(state.read_text().strip(), "recording", "claimed before the encoder proved itself")
        self.wait_for(lambda: state.read_text().strip() == "recording")
        (self.work / "finished").touch()
        self.wait_for(lambda: any(self.pending.glob("*.mkv")))
        [closed] = self.pending.glob("*.mkv")
        self.assertEqual(closed.read_bytes(), b"recording")
        self.assertFalse(active.exists())

    def test_a_failed_video_with_footage_is_queued_as_partial_and_an_empty_one_is_not(self):
        args = self.start("standard", upload=True, status=1)
        active = Path(args[-1])
        self.assertTrue(active.exists())
        (self.work / "finished").touch()
        self.wait_for(lambda: not active.exists())
        self.wait_for(lambda: any(self.pending.glob("screen-partial-*.mkv")))
        [kept] = self.pending.glob("*.mkv")
        self.assertEqual(kept.read_bytes(), b"recording")
        self.assertEqual((self.work / "state").read_text().strip(), "failed")

    def test_a_failed_video_without_footage_is_not_queued(self):
        args = self.start("standard", upload=True, status=1)
        active = Path(args[-1])
        active.write_bytes(b"")
        (self.work / "finished").touch()
        self.wait_for(lambda: (self.work / "state").read_text().strip() == "failed")
        self.wait_for(lambda: not active.exists())
        self.assertEqual(list(self.pending.glob("*.mkv")), [])

    def test_a_stop_during_capture_publishes_the_partial_segment(self):
        args = self.start("low", upload=True)
        active = Path(args[-1])
        self.assertTrue(active.exists())
        process = self.process
        os.killpg(process.pid, signal.SIGTERM)
        self.assertEqual(process.wait(timeout=5), 0)
        [kept] = self.pending.glob("screen-*.mkv")
        self.assertEqual(kept.read_bytes(), b"recording")
        self.assertFalse(active.exists())

    def test_a_stop_during_the_start_delay_does_not_wait_for_the_scheduled_start(self):
        self.config.write_text("MODE=low\nSTART_DELAY=30\nSTART_AT=2999-01-01\nMIN_FREE_MB=0\nALLOW_PLAINTEXT=1\n")
        log = self.work / "log"
        with log.open("w") as out:
            process = subprocess.Popen(
                ["bash", self.recorder], start_new_session=True, stdout=out, stderr=subprocess.STDOUT,
                env=dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}"),
            )

        def stop():
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait(timeout=5)

        self.addCleanup(stop)
        self.wait_for(lambda: "desktop is up" in log.read_text())
        time.sleep(.5)  # now in the delay
        os.killpg(process.pid, signal.SIGTERM)
        self.assertEqual(process.wait(timeout=5), 0)

    def test_a_segment_left_by_a_kill_is_published_at_the_next_start(self):
        self.folder.mkdir(parents=True)
        (self.folder / ".capturing.mkv").write_bytes(b"left over")
        self.start("low", upload=True)
        [kept] = self.pending.glob("screen-recovered-*.mkv")
        self.assertEqual(kept.read_bytes(), b"left over")

    @unittest.skipIf(os.geteuid() == 0, "root ignores directory permissions")
    def test_a_segment_that_cannot_be_recovered_is_kept_and_nothing_new_is_captured(self):
        self.pending.mkdir(parents=True)
        self.pending.chmod(0o555)
        self.addCleanup(self.pending.chmod, 0o755)
        (self.folder / ".capturing.mkv").write_bytes(b"left over")
        self.config.write_text("MODE=low\nSTART_DELAY=0\nMIN_FREE_MB=0\nUPLOAD_STICK=test-stick\nALLOW_PLAINTEXT=1\n")
        done = subprocess.run(
            ["bash", self.recorder], timeout=5, capture_output=True,
            env=dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}",
                     CK_TEST_ENCODER_STATUS="0", CK_TEST_CAPTURE=str(self.work)),
        )
        self.assertEqual(done.returncode, 1)
        self.assertEqual((self.folder / ".capturing.mkv").read_bytes(), b"left over")
        self.assertFalse((self.work / "args.json").exists())

    def test_local_snapshots_use_atomic_writing_outside_the_upload_queue(self):
        args = self.start("snapshots")
        self.assertEqual(args[args.index("-atomic_writing") + 1], "1")
        self.assertEqual(Path(args[-1]).parent, self.folder / "snapshots")
        self.assertTrue(args[-1].endswith("-%08d.jpg"))
        self.assertFalse((self.folder / "upload-ready").exists())

    def test_encrypted_video_never_writes_plaintext_even_when_killed(self):
        args = self.start("low", upload=True, encrypt=True)
        self.assertEqual(args[-1], "pipe:1")
        self.assertEqual(args[args.index("-t") + 1], "60", "a cut loses the whole encrypted segment")
        partial = self.folder / ".capturing.age"
        self.wait_for(lambda: partial.exists() and partial.stat().st_size > 0)
        self.assertEqual(list(self.pending.iterdir()), [])
        os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait(timeout=5)
        [partial] = [path for path in self.folder.rglob("*") if path.is_file()]
        self.assertEqual(partial.read_bytes(), b"age-fixture")

    def test_gracefully_stopped_encrypted_video_is_published(self):
        args = self.start("low", upload=True, encrypt=True)
        self.assertEqual(args[-1], "pipe:1")
        partial = self.folder / ".capturing.age"
        self.wait_for(lambda: partial.exists() and partial.stat().st_size > 0)
        os.killpg(self.process.pid, signal.SIGTERM)
        self.assertEqual(self.process.wait(timeout=5), 0)
        [published] = self.pending.glob("screen-*.mkv.age")
        self.assertEqual(published.read_bytes(), b"age-fixture")

    def test_failed_encryptor_discards_its_output_and_retries(self):
        fail_encryption = self.work / "encryption-fails"
        fail_encryption.touch()
        self.start("low", upload=True, encrypt=True)
        partial = self.folder / ".capturing.age"
        self.wait_for(lambda: partial.exists() and partial.stat().st_size > 0)
        (self.work / "finished").touch()
        state = self.work / "state"
        self.wait_for(lambda: state.read_text().strip() == "failed" or any(self.pending.iterdir()))
        self.assertEqual(list(self.pending.iterdir()), [])
        self.assertEqual(state.read_text().strip(), "failed")
        self.assertFalse(partial.exists())

        fail_encryption.unlink()
        (self.work / "args.json").unlink()
        self.wait_for(lambda: any(self.pending.glob("screen-*.mkv.age")), timeout=10)
        [published] = self.pending.iterdir()
        self.assertEqual(published.read_bytes(), b"age-fixture")

    def test_periodic_snapshot_is_piped_and_published_as_a_separate_age_file(self):
        args = self.start("snapshots", upload=True, encrypt=True)
        self.assertEqual(args[-1], "pipe:1")
        self.assertEqual(args[args.index("-frames:v") + 1], "1")
        self.assertEqual(list(self.pending.iterdir()), [])
        (self.work / "finished").touch()
        self.wait_for(lambda: any(self.pending.glob("snapshot-*.jpg.age")))
        [published] = self.pending.glob("snapshot-*.jpg.age")
        self.assertEqual(published.read_bytes(), b"age-fixture")
