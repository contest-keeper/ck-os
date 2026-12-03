import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


BASE = Path(__file__).resolve().parents[1]
USER = BASE / "image/keeper/rootfs/etc/skel/.config/VSCodium/User"
RUN_FILE = BASE / "image/keeper/rootfs/usr/local/bin/ck-run-file"


class VSCodiumRunTests(unittest.TestCase):
    def test_run_key_starts_a_task_that_exists(self):
        # The integrated terminal is switched off, so F5 must start the xterm task and nothing else.
        tasks = json.loads((USER / "tasks.json").read_text())["tasks"]
        keys = {k["key"]: k for k in json.loads((USER / "keybindings.json").read_text()) if k["command"] == "workbench.action.tasks.runTask"}
        self.assertEqual(set(keys), {"f5", "ctrl+f5"})
        labels = {t["label"] for t in tasks}
        for binding in keys.values():
            self.assertIn(binding["args"], labels)

    def test_task_uses_xterm_and_the_helper_not_the_integrated_terminal(self):
        (task,) = json.loads((USER / "tasks.json").read_text())["tasks"]
        self.assertEqual(task["type"], "process")
        self.assertEqual(task["command"], "/usr/bin/xterm")
        self.assertIn("/usr/local/bin/ck-run-file", task["args"])
        self.assertIn("${file}", task["args"])
        # A solution that opens "input.txt" must find it next to its source, as it does from Code::Blocks.
        self.assertEqual(task["options"]["cwd"], "${fileDirname}")

    def test_helper_is_a_unix_script_and_installed_executable(self):
        self.assertNotIn(b"\r", RUN_FILE.read_bytes())
        self.assertIn("ck-run-file", (BASE / "tools/build-image").read_text())

    def test_debugger_is_installed_for_code_blocks(self):
        # Code::Blocks starts gdb for Debug; the minimal image does not pull it in on its own.
        packages = [line for line in (BASE / "tools/build-image").read_text().splitlines() if "codeblocks" in line and "--include" in line]
        self.assertTrue(packages)
        self.assertIn(",gdb,", packages[0])


class HelperRunTests(unittest.TestCase):
    def run_helper(self, name, source):
        # The folder is inside the repository and the paths are relative, because WSL's bash cannot open a
        # Windows path; the folder is removed again at the end.
        with tempfile.TemporaryDirectory(dir=BASE, prefix=".run-test-") as d:
            path = Path(d) / name
            path.write_text(source)
            relative = path.relative_to(BASE).as_posix()
            return subprocess.run(["bash", RUN_FILE.relative_to(BASE).as_posix(), relative], cwd=BASE, text=True, capture_output=True)

    def need(self, tool):
        if shutil.which("bash") and shutil.which(tool):
            return
        message = f"{tool} is not installed here, so the helper was not run"
        if os.environ.get("CK_TOOLCHAIN_REQUIRED"):
            self.fail(message)
        self.skipTest(message)

    def test_runs_a_cpp_file_and_reports_its_exit_code(self):
        self.need("g++")
        # The name must stay one argument: nothing in it may be read by a shell. Plain on Windows, because WSL's
        # bash.exe reads the arguments through a shell of its own.
        name = "a.cpp" if os.name == "nt" else "a b;$(exit 9).cpp"
        result = self.run_helper(name, 'int main(){ __builtin_puts("hello-ck"); return 3; }\n')
        self.assertEqual(result.returncode, 3)
        self.assertIn("hello-ck", result.stdout)
        self.assertIn("exit code 3", result.stdout)

    def test_a_file_that_is_not_cpp_is_refused(self):
        self.need("bash")
        result = self.run_helper("a.py", "print('hello-ck')\n")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("only C++", result.stderr)
        self.assertNotIn("hello-ck", result.stdout)


if __name__ == "__main__":
    unittest.main()
