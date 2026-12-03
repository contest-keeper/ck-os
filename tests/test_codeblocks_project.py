import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from xml.etree import ElementTree

BASE = Path(__file__).resolve().parents[1]
WRAPPER = BASE / "image/keeper/rootfs/usr/local/bin/ck-codeblocks"
DESKTOP = BASE / "image/keeper/rootfs/etc/skel/Desktop/codeblocks.desktop"
CONFIG = BASE / "image/keeper/rootfs/etc/skel/.config/codeblocks/default.conf"


class DebugProjectTests(unittest.TestCase):
    def setUp(self):
        if not shutil.which("bash"):
            self.skipTest("bash is not available")
        # On Windows "bash" may be WSL's, which cannot open this folder: that is a skip, not a failure.
        if subprocess.run(["bash", "-c", 'test -f "$0"', WRAPPER.as_posix()]).returncode != 0:
            self.skipTest("this bash cannot open the repository")
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.bin = self.dir / "bin"
        self.bin.mkdir()
        # A stand-in for Code::Blocks that only prints what it was asked to open.
        fake = self.bin / "codeblocks"
        fake.write_text('#!/bin/sh\nfor a in "$@"; do echo "OPEN $a"; done\n')
        fake.chmod(0o755)
        self.home = self.dir / "home"
        self.home.mkdir()

    def run_wrapper(self, *args):
        env = dict(os.environ, PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}", HOME=self.home.as_posix())
        return subprocess.run(["bash", WRAPPER.as_posix(), *args], env=env, text=True, capture_output=True)

    def opened(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        return [line.removeprefix("OPEN ") for line in result.stdout.splitlines()]

    def test_a_loose_cpp_file_is_opened_through_a_debug_project(self):
        source = self.dir / "My & Task.cpp"
        source.write_text("int main() {}\n")
        (opened,) = self.opened(self.run_wrapper(source.as_posix()))
        project = Path(opened)
        self.assertEqual(project.name, "My & Task.cbp")
        root = ElementTree.parse(project).getroot()
        # Debug is greyed out in Code::Blocks without a target; the target must debug: -g and no optimisation.
        (target,) = root.iter("Target")
        self.assertEqual(target.get("title"), "Debug")
        flags = [a.get("option") for a in root.iter("Add")]
        self.assertIn("-g", flags)
        self.assertIn("-std=c++20", flags)
        self.assertFalse([f for f in flags if f.startswith("-O")])
        self.assertEqual(target.find("Option[@type]").get("type"), "1")
        (unit,) = root.iter("Unit")
        self.assertEqual(unit.get("filename"), "My & Task.cpp")

    def test_an_existing_project_is_kept_and_a_c_file_gets_no_cpp_standard(self):
        source = self.dir / "a.c"
        source.write_text("int main(void) { return 0; }\n")
        project = self.dir / "a.cbp"
        self.opened(self.run_wrapper(source.as_posix()))
        self.assertNotIn("-std=c++20", project.read_text())
        project.write_text("mine")
        self.assertEqual(self.opened(self.run_wrapper(source.as_posix())), [str(project)])
        self.assertEqual(project.read_text(), "mine")

    def test_other_files_and_projects_are_passed_on_unchanged(self):
        project = self.dir / "x.cbp"
        project.write_text("<x/>")
        note = self.dir / "notes.txt"
        note.write_text("hi")
        self.assertEqual(self.opened(self.run_wrapper(project.as_posix(), note.as_posix())), [str(project), str(note)])
        self.assertEqual(list(self.dir.glob("*.cbp")), [project])

    def test_without_a_file_the_first_program_opens_and_is_not_overwritten(self):
        (project_name,) = self.opened(self.run_wrapper())
        folder = self.home / "Documents/first-program"
        self.assertEqual(Path(project_name), folder / "main.cbp")
        (folder / "main.cpp").write_text("// the contestant's code\n")
        self.opened(self.run_wrapper())
        self.assertEqual((folder / "main.cpp").read_text(), "// the contestant's code\n")

    def test_the_launcher_uses_the_wrapper_and_the_image_installs_it_executable(self):
        self.assertIn("Exec=/usr/local/bin/ck-codeblocks %F", DESKTOP.read_text())
        self.assertNotIn(b"\r", WRAPPER.read_bytes())
        self.assertRegex((BASE / "tools/build-image").read_text(), r"for f in [^;]*\bck-codeblocks\b[^;]*; do")

    def test_the_default_compiler_options_do_not_optimise(self):
        # An optimised build moves and drops lines and variables, so breakpoints and watches would not match the code.
        options = ElementTree.parse(CONFIG).getroot().findtext("compiler/sets/gcc/COMPILER_OPTIONS/str")
        self.assertNotIn("-O", options)


if __name__ == "__main__":
    unittest.main()
