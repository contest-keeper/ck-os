"""The debian image's fluxbox desktop: nothing in it starts a shell or unlocks the desktop (threat 1, 11, 15)."""

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
ROOTFS = BASE / "image/profiles/debian/rootfs"
FLUXBOX = ROOTFS / "etc/ck/fluxbox"


def lines(path):
    return [line.strip() for line in path.read_text(encoding="utf-8").splitlines() if line.strip() and line[0] not in "#!"]


class FluxboxConfigTests(unittest.TestCase):
    def test_every_file_fluxbox_reads_is_a_system_file(self):
        init = dict(line.split(":", 1) for line in lines(FLUXBOX / "init"))
        files = {key: value.strip() for key, value in init.items() if key.endswith(("File", "Overlay", "windowMenu"))}
        self.assertEqual(len(files), 8, files)
        for key, value in files.items():
            self.assertTrue(value.startswith(("/etc/ck/fluxbox/", "/usr/share/fluxbox/")), f"{key}: {value}")
        self.assertEqual(init["session.screen0.toolbar.visible"].strip(), "false")
        self.assertEqual(init["session.screen0.allowRemoteActions"].strip(), "false")
        session = (ROOTFS / "usr/local/bin/ck-session").read_text(encoding="utf-8")
        self.assertIn("exec fluxbox -rc /etc/ck/fluxbox/init\n", session)
        self.assertIn("tint2 -c /etc/ck/desktop/tint2rc\n", session)
        self.assertIn("--search-paths /etc/xdg/autostart", session)

    def test_shortcuts_only_handle_windows(self):
        allowed = {
            "HideMenus", "RootMenu", "NextWindow", "PrevWindow", "Close", "Maximize", "Minimize", "Fullscreen",
            "WindowMenu", "ShowDesktop", "MacroCmd", "MoveTo", "ResizeTo", "MaximizeWindow", "Focus", "Raise",
            "ActivateTab", "StartMoving", "StartResizing",
        }
        for line in lines(FLUXBOX / "keys"):
            _, action = line.split(":", 1)
            names = [action.split()[0]] + re.findall(r"\{(\w+)", action)
            self.assertLessEqual(set(names), allowed, line)

    def test_menu_starts_only_the_contest_programs(self):
        commands = []
        for line in lines(FLUXBOX / "menu"):
            tag = re.match(r"\[(\w+)\]", line).group(1)
            # [config], [reconfig], [restart], [exit], [commanddialog] and the like would let the desktop be changed or left.
            self.assertIn(tag, {"begin", "end", "exec", "separator"}, line)
            if tag == "exec":
                commands.append(re.search(r"\{(.*)\}", line).group(1))
        self.assertEqual(commands, [
            "chromium", "codium", "/usr/local/bin/ck-codeblocks", "thunar", "/usr/local/bin/ck-messages",
            "/usr/local/bin/ck-refresh-connection", "/usr/local/bin/ck-privacy --how-to",
            "chromium file:///opt/ck-docs/index.html", "dm-tool switch-to-greeter",
            "/usr/local/bin/ck-power restart", "/usr/local/bin/ck-power off",
        ])
        tags = {re.match(r"\[(\w+)\]", line).group(1) for line in lines(FLUXBOX / "windowmenu")}
        self.assertEqual(tags, {"begin", "end", "maximize", "iconify", "close"})

    def test_bar_shows_start_and_the_recording_indicator(self):
        bar = (ROOTFS / "etc/ck/desktop/tint2rc").read_text(encoding="utf-8")
        self.assertIn("button_text = Start\n", bar)
        self.assertIn("execp_command = /usr/local/bin/ck-recording-indicator |", bar)
        items = re.search(r"^panel_items = (\w+)$", bar, re.M).group(1)
        for item in "PTSEC":
            self.assertIn(item, items)

    def test_super_arrows_tile(self):
        keys = (FLUXBOX / "keys").read_text(encoding="utf-8")
        for key in ("Left", "Right", "Up"):
            self.assertIn(f"Mod4 {key} :", keys)
        self.assertIn('xdotool key "super+$key"', (ROOTFS / "usr/local/bin/ck-snap").read_text(encoding="utf-8"))


@unittest.skipUnless(os.name == "posix", "runs the image's bash scripts")
class DesktopIconTests(unittest.TestCase):
    def test_icons_follow_the_desktop_folder_and_names_stay_data(self):
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp)
            (home / "Desktop").mkdir()
            (home / "Desktop/a.desktop").write_text("[Desktop Entry]\nName=Editor\nIcon=codium\n", encoding="utf-8")
            hostile = home / "Desktop/x'; touch pwned; '.txt"
            hostile.write_text("x", encoding="utf-8")
            (home / "codium.png").write_bytes(b"png")
            env = dict(os.environ, HOME=temp, CK_ICON_DIRS=temp, CK_FALLBACK_ICON="/fallback.png")
            subprocess.run(["bash", str(ROOTFS / "usr/local/bin/ck-desktop-icons"), "--once"], env=env, check=True)
            icons = sorted((home / ".idesktop").glob("*.lnk"))
            self.assertEqual(len(icons), 2)
            text = "".join(icon.read_text(encoding="utf-8") for icon in icons)
            self.assertIn("Caption: Editor\n", text)
            self.assertIn(f"Icon: {temp}/codium.png\n", text)
            command = next(line for line in text.splitlines() if "Command: thunar" in line).split("Command: ", 1)[1]
            shown = subprocess.run(["sh", "-c", f"printf %s {command.removeprefix('thunar ')}"], cwd=temp,
                                   capture_output=True, text=True, check=True).stdout
            self.assertEqual(shown, str(hostile))
            self.assertFalse((home / "pwned").exists())


if __name__ == "__main__":
    unittest.main()
