"""Show the countdown where IceWM has no command widget."""

import subprocess

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

window = Gtk.Window(title="Contest countdown")
window.set_decorated(False)
window.set_keep_above(True)
window.set_skip_taskbar_hint(True)
window.set_accept_focus(False)
window.stick()
window.connect("destroy", Gtk.main_quit)
label = Gtk.Label(margin=7)
window.add(label)

style = Gtk.CssProvider()
style.load_from_data(b"window { background: #ffffff; color: #101828; } label { font-weight: bold; }")
window.get_style_context().add_provider(style, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
label.get_style_context().add_provider(style, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)


def refresh():
    try:
        line = subprocess.check_output(
            ["/usr/local/bin/ck-countdown", "--line"], text=True, timeout=1
        ).strip()
        markup = line.removeprefix("<txt>").removesuffix("</txt>")
    except (OSError, subprocess.SubprocessError):
        markup = ""
    if not markup.strip():
        window.hide()
        return True
    label.set_markup(markup)
    if not window.get_visible():
        window.show_all()
        display = Gdk.Display.get_default()
        monitor = display.get_primary_monitor() or display.get_monitor(0)
        area = monitor.get_workarea()
        window.move(area.x + area.width - window.get_size()[0] - 8, area.y + 8)
    return True


refresh()
GLib.timeout_add_seconds(1, refresh)
Gtk.main()
