import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from xml.etree import ElementTree


BASE = Path(__file__).resolve().parents[1]
USER = BASE / "image/keeper/rootfs/etc/skel/.config/VSCodium/User"
RUN_FILE = BASE / "image/keeper/rootfs/usr/local/bin/ck-run-file"
TOOLBAR = BASE / "image/keeper/rootfs/usr/share/codium/resources/app/extensions/ck.toolbar"
CODEBLOCKS = BASE / "image/keeper/rootfs/etc/skel/.config/codeblocks/default.conf"


def user_json(name):
    return json.loads((USER / name).read_text())


def task(label):
    (found,) = [t for t in user_json("tasks.json")["tasks"] if t["label"] == label]
    return found


class VSCodiumRunTests(unittest.TestCase):
    def test_ctrl_f5_runs_and_f5_is_left_to_the_debugger(self):
        keys = {k["key"]: k for k in user_json("keybindings.json")}
        self.assertEqual(keys["ctrl+f5"]["args"], "Run current file")
        self.assertNotIn("f5", keys)

    def test_run_task_uses_xterm_and_the_helper_not_the_integrated_terminal(self):
        run = task("Run current file")
        # "process" hands the file name to xterm as one argument; a "shell" task would let a shell read it.
        self.assertEqual(run["type"], "process")
        self.assertEqual(run["command"], "/usr/bin/xterm")
        self.assertEqual(run["args"], ["-hold", "-e", "/usr/local/bin/ck-run-file", "${file}"])
        # A solution that opens "input.txt" must find it next to its source, as it does from Code::Blocks.
        self.assertEqual(run["options"]["cwd"], "${fileDirname}")

    def test_f5_has_one_debug_configuration_that_debugs_what_the_build_task_made(self):
        # One configuration, so F5 never asks which; it works on a single file because it lives in the user settings.
        (launch,) = user_json("settings.json")["launch"]["configurations"]
        build = task(launch["preLaunchTask"])
        self.assertEqual(build["type"], "process")
        self.assertEqual(build["args"][build["args"].index("-o") + 1], launch["target"])
        # Without these the variables read "optimized out" or there are none.
        self.assertIn("-g", build["args"])
        self.assertIn("-O0", build["args"])
        # The program reads its input in this window; the integrated terminal is off.
        self.assertEqual(launch["terminal"], "/usr/bin/xterm")

    def test_without_workspace_trust_no_folder_runs_a_task_by_being_opened(self):
        settings = user_json("settings.json")
        # Trust is off so that a single opened file can be run; this keeps a folder from starting tasks by itself.
        self.assertFalse(settings["security.workspace.trust.enabled"])
        self.assertEqual(settings["task.allowAutomaticTasks"], "off")

    def test_both_editors_compile_and_complete_the_same_standard(self):
        codeblocks = ElementTree.parse(CODEBLOCKS).getroot()
        self.assertEqual(codeblocks.findtext("compiler/sets/gcc/COMPILER_OPTIONS/str").strip(), "-std=c++20;-g;")
        # Without -g a loose file is built with no symbols and no breakpoint can ever hit.
        self.assertIn("-g;", codeblocks.findtext("compiler/sets/gcc/COMPILER_OPTIONS/str"))
        self.assertIn("-std=c++20", task("Build for debugging")["args"])
        self.assertIn("-std=c++20", user_json("settings.json")["clangd.fallbackFlags"])
        self.assertIn("g++ -std=c++20 ", RUN_FILE.read_text())

    def test_code_blocks_starts_with_gcc_and_gdb_chosen(self):
        codeblocks = ElementTree.parse(CODEBLOCKS).getroot()
        self.assertEqual(codeblocks.findtext("compiler/DEFAULT_COMPILER/str").strip(), "gcc")
        # Code::Blocks has no debugger path of its own on Linux: Debug fails without it.
        self.assertEqual(codeblocks.findtext("debugger_common/sets/gdb_debugger/conf1/values/EXECUTABLE_PATH/str").strip(), "/usr/bin/gdb")
        # A compiler with no entry makes the first start ask which compiler to use.
        self.assertGreater(len(codeblocks.find("compiler/sets")), 20)

    def test_debug_terminal_fix_changes_the_line_or_stops_the_build(self):
        fix = BASE / "image/keeper/fix-debug-terminal.py"
        with tempfile.TemporaryDirectory() as d:
            console = Path(d) / "usr/share/codium/resources/app/extensions/webfreak.debug/out/src/backend/linux/console.js"
            console.parent.mkdir(parents=True)
            console.write_text("    if (fs.existsSync(ttyFileOutput)) {")
            subprocess.run([sys.executable, fix, d], check=True)
            # The JavaScript must keep the two characters backslash and n, not a raw newline inside the quotes.
            self.assertIn(r'.includes("\n")) {', console.read_text())
            # Run again, the line is gone: a new extension version must not slip through unfixed.
            self.assertNotEqual(subprocess.run([sys.executable, fix, d], capture_output=True).returncode, 0)
        self.assertIn("fix-debug-terminal.py", (BASE / "tools/build-image").read_text())

    def test_debug_terminal_fix_refuses_a_file_that_a_link_points_outside_the_image(self):
        fix = BASE / "image/keeper/fix-debug-terminal.py"
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as outside:
            target = Path(outside) / "console.js"
            target.write_text("    if (fs.existsSync(ttyFileOutput)) {")
            link = Path(d) / "usr/share/codium/resources/app/extensions/webfreak.debug/out/src/backend/linux/console.js"
            link.parent.mkdir(parents=True)
            try:
                link.symlink_to(target)
            except OSError:
                self.skipTest("symbolic links are not available here")
            self.assertNotEqual(subprocess.run([sys.executable, fix, d], capture_output=True).returncode, 0)
            self.assertNotIn("includes(", target.read_text())

    def test_helper_is_a_unix_script_and_installed_executable(self):
        self.assertNotIn(b"\r", RUN_FILE.read_bytes())
        self.assertIn("ck-run-file", (BASE / "tools/build-image").read_text())

    def test_debugger_is_installed_for_code_blocks(self):
        # Code::Blocks starts gdb for Debug; the minimal image does not pull it in on its own.
        packages = [line for line in (BASE / "tools/build-image").read_text().splitlines() if "codeblocks" in line and "--include" in line]
        self.assertTrue(packages)
        self.assertIn(",gdb,", packages[0])


class VSCodiumButtonTests(unittest.TestCase):
    def test_run_and_debug_buttons_sit_in_the_editor_title_for_c_and_cpp(self):
        package = json.loads((TOOLBAR / "package.json").read_text())
        commands = {c["command"]: c for c in package["contributes"]["commands"]}
        self.assertEqual(set(commands), {"ck.run", "ck.debug"})
        menu = package["contributes"]["menus"]["editor/title"]
        self.assertEqual({item["command"] for item in menu}, {"ck.run", "ck.debug"})
        for item in menu:
            self.assertIn(item["command"], commands)
            self.assertTrue(item["group"].startswith("navigation"))
            self.assertEqual(item["when"], "resourceLangId == cpp")  # the run helper builds C++ only
        self.assertIn("onLanguage:cpp", package["activationEvents"])
        self.assertTrue(all("icon" in c for c in commands.values()))

    def run_extension(self, dirty_after_save, during_save=""):
        # Loads the real extension.js against a stand-in "vscode" module and presses both buttons.
        script = """
const Module = require("module"); const path = require("path");
const calls = []; const handlers = {};
const doc = { isDirty: true, save: async () => { calls.push("save"); doc.isDirty = %s; %s return !doc.isDirty; } };
const vscode = { window: { activeTextEditor: { document: doc }, showErrorMessage: (m) => calls.push("error") },
  commands: { registerCommand: (id, fn) => { handlers[id] = fn; return {}; },
              executeCommand: async (...a) => { calls.push(a.join("|")); } } };
const load = Module._load;
Module._load = (r, ...rest) => (r === "vscode" ? vscode : load(r, ...rest));
(async () => {
  require(path.resolve(process.argv[1])).activate({ subscriptions: [] });
  for (const id of ["ck.run", "ck.debug"]) { doc.isDirty = true; vscode.window.activeTextEditor = { document: doc }; calls.push(id); await handlers[id](); }
  console.log(JSON.stringify(calls));
})();
""" % (dirty_after_save, during_save)
        out = subprocess.run(["node", "-e", script, str(TOOLBAR / "extension.js")], capture_output=True, text=True, check=True)
        return json.loads(out.stdout)

    @unittest.skipUnless(shutil.which("node"), "node is not installed")
    def test_buttons_save_first_then_do_what_the_keys_do(self):
        self.assertEqual(self.run_extension("false"), [
            "ck.run", "save", "workbench.action.tasks.runTask|Run current file",
            "ck.debug", "save", "workbench.action.debug.start"])
        # Same task as Ctrl+F5, so the task label has to exist.
        self.assertEqual(task("Run current file")["label"], "Run current file")

    @unittest.skipUnless(shutil.which("node"), "node is not installed")
    def test_nothing_starts_when_the_save_did_not_happen(self):
        self.assertEqual(self.run_extension("true"), ["ck.run", "save", "error", "ck.debug", "save", "error"])

    @unittest.skipUnless(shutil.which("node"), "node is not installed")
    def test_nothing_starts_when_another_file_became_active_during_the_save(self):
        switch = "vscode.window.activeTextEditor = { document: { isDirty: true } };"
        self.assertEqual(self.run_extension("false", switch), ["ck.run", "save", "error", "ck.debug", "save", "error"])

    def test_extension_is_plain_javascript_without_dependencies(self):
        package = json.loads((TOOLBAR / "package.json").read_text())
        self.assertNotIn("dependencies", package)
        self.assertEqual(package["license"], "Apache-2.0")
        self.assertEqual(package["main"], "./extension.js")
        self.assertTrue((TOOLBAR / "extension.js").is_file())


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
