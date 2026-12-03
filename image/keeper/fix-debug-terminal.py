"""Make the Native Debug extension wait until the program window has written its terminal name.

The extension reads the file as soon as it exists, which can be before `tty` has written into it (about one start
in ten): the debugged program then gets no window to read its input from. Usage: fix-debug-terminal.py IMAGE_ROOT
"""
import sys
from pathlib import Path

CONSOLE_JS = "usr/share/codium/resources/app/extensions/webfreak.debug/out/src/backend/linux/console.js"
OLD = "if (fs.existsSync(ttyFileOutput)) {"
NEW = r'if (fs.existsSync(ttyFileOutput) && fs.readFileSync(ttyFileOutput).includes("\n")) {'

root = Path(sys.argv[1]).resolve()
path = (root / CONSOLE_JS).resolve()
# Guard: the file to edit must stay inside the image being built, whatever the argument or a link says.
if not path.is_relative_to(root):
    sys.exit(f"{path}: outside {root}")
text = path.read_text(encoding="utf-8")
# Guard: a new extension version may change this line; the build must stop, not ship the race again.
if text.count(OLD) != 1:
    sys.exit(f"{path}: the line to fix was not found exactly once")
path.write_text(text.replace(OLD, NEW), encoding="utf-8")
