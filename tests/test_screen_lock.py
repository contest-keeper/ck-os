"""Run ck-screen lock with stub system tools.

Run on Linux or WSL: python3 -m unittest discover -s tests -v
The test runs a copy of the script with its state folder moved and the root check removed. It does not replace
a booted check of the lock.
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "image/keeper/rootfs/usr/local/sbin/ck-screen"
# Session c9 is the sign-in screen and is in front; c2 is the contestant's desktop behind it.
LOGINCTL = """#!/bin/sh
case "$1 $2 $4" in
  "show-seat seat0 ActiveSession") echo c9 ;;
  "show-user contestant Display") echo c2 ;;
  "show-session c2 Name") echo contestant ;;
  "show-session c2 Seat") echo seat0 ;;
  "show-session c2 Type") echo x11 ;;
  "show-session c9 Name") echo lightdm ;;
  "show-session c9 Class") echo greeter ;;
esac
"""
STUBS = {
    "loginctl": LOGINCTL,
    "systemctl": '#!/bin/sh\n[ "$1" = show ] && echo frozen\nexit 0\n',
    "busctl": "#!/bin/sh\n",
    "flock": "#!/bin/sh\n",
    "id": "#!/bin/sh\necho 1000\n",
}


class ScreenLockTests(unittest.TestCase):
    def test_a_lock_takes_the_desktop_the_contestant_left_with_switch_user(self):
        with tempfile.TemporaryDirectory(prefix="ck-screen-test-") as temp:
            base = Path(temp)
            for name, text in STUBS.items():
                (base / name).write_text(text)
                (base / name).chmod(0o755)
            source = SCRIPT.read_text()
            self.assertIn("[[ $EUID == 0 ]] || exit 1\n", source)
            script = base / "ck-screen"
            script.write_text(source.replace("/run/ck-screen", temp).replace("[[ $EUID == 0 ]] || exit 1\n", ""))
            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}")
            result = subprocess.run(["bash", str(script), "lock"], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((base / "session").read_text(), "c2\n")


if __name__ == "__main__":
    unittest.main()
