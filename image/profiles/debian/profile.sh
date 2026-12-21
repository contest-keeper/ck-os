#!/usr/bin/env bash
# Debian-specific inputs for tools/build-image.
# The image builder consumes the variables assigned by this sourced file.
# shellcheck disable=SC2034

configure_debian_profile() {
  SUITE=trixie
  SNAPSHOT=${CK_SNAPSHOT:-20261119T000000Z}
  MIRROR=${CK_MIRROR:-https://snapshot.debian.org/archive/debian/$SNAPSHOT}
  local security_mirror=${CK_SECURITY_MIRROR:-https://snapshot.debian.org/archive/debian-security/$SNAPSHOT}
  # Debian keeps hardware firmware apart from the kernel. Without it the screen or Wi-Fi of many computers does not start.
  local firmware=firmware-amd-graphics,firmware-intel-graphics,firmware-nvidia-graphics,firmware-misc-nonfree
  firmware+=,firmware-iwlwifi,firmware-realtek,firmware-atheros,firmware-brcm80211,firmware-mediatek
  KERNEL_PACKAGES=linux-image-amd64,$firmware
  # The desktop is fluxbox with a tint2 bar (recording indicator, tray, clock), idesk icons, dunst pop-ups and dex for
  # the autostart entries; thunar opens folders. Fluxbox uses about 90 MB less memory than the Xfce session.
  # x11-utils is only recommended by Debian's desktop packages; ck-recorder finds the screen with its xdpyinfo.
  # x11-xserver-utils (xrdb): without it Xsession stops at a warning box and the session never starts.
  DESKTOP_PACKAGES=fluxbox,tint2,idesk,dunst,dex,volumeicon-alsa,hsetroot,xdotool,xinput,thunar,libglib2.0-bin,tango-icon-theme
  DESKTOP_PACKAGES+=,x11-utils,x11-xserver-utils,lightdm,lightdm-gtk-greeter,xserver-xorg,xterm,dbus-user-session,fonts-dejavu-core
  # Compressed swap in memory, set up from /etc/systemd/zram-generator.conf.
  DESKTOP_PACKAGES+=,systemd-zram-generator
  PANEL_PACKAGES=
  SESSION_PACKAGE=fluxbox
  BROWSER=chromium
  BROWSER_PACKAGES=chromium
  APT_SOURCES=(
    "deb $MIRROR $SUITE main non-free-firmware"
    "deb $MIRROR $SUITE-updates main non-free-firmware"
    "deb $security_mirror $SUITE-security main non-free-firmware"
  )
  APT_KEYRING=${CK_DEBIAN_KEYRING:-/usr/share/keyrings/debian-archive-keyring.gpg}
  APT_PROFILE_OPTIONS=(
    "--keyring=$APT_KEYRING"
    "--aptopt=Acquire::Check-Valid-Until \"false\""
  )
}

configure_debian_lightdm() {
  local pam=$1/etc/pam.d/lightdm
  grep -Fxq '@include common-auth' "$pam" || {
    echo 'ERROR: Debian LightDM PAM stack has no common-auth include' >&2
    return 1
  }
  # The common Keeper PAM guard is prepended by build-image before these rules can run.
  sed -i '/^@include common-auth$/i auth sufficient pam_succeed_if.so user ingroup nopasswdlogin' "$pam"
}

# finish_debian_chromium ROOT: the Keeper files are written for Firefox; point every launcher at Chromium instead.
finish_debian_chromium() {
  local root=$1
  rm -rf "$root/usr/lib/firefox" "$root/etc/skel/Desktop/firefox.desktop"
  sed -i 's/firefox/chromium/g' "$root/etc/xdg/xdg-xubuntu/menus/xfce-applications.menu" \
    "$root/etc/xdg/xdg-xubuntu/xfce4/helpers.rc" "$root/etc/xdg/xdg-xubuntu/xfce4/whiskermenu/defaults.rc" \
    "$root/usr/share/applications/ck-documentation.desktop" "$root/etc/skel/Desktop/ck-documentation.desktop" \
    "$root/usr/local/bin/ck-warm-up"
}

# finish_debian_fluxbox ROOT: what the payload copy cannot express.
finish_debian_fluxbox() {
  local root=$1
  chmod 0755 "$root"/usr/local/bin/{ck-session,ck-desktop-icons,ck-snap,ck-power}
  # One session only: the stock "fluxbox" and "Default Xsession" entries of the login screen read the settings in
  # the home folder, and a desktop started that way has no recording indicator.
  find "$root/usr/share/xsessions" -name '*.desktop' ! -name ck.desktop -delete
  # Thunar's stock actions include "Open Terminal Here"; ours are empty.
  install -D -m 0644 "$root/etc/xdg/xdg-xubuntu/Thunar/uca.xml" "$root/etc/xdg/Thunar/uca.xml"
  # The Xfce files of the other profiles are unused here.
  rm -rf "${root:?}/etc/xdg/xdg-xubuntu" "${root:?}/etc/xdg/xfce4/kiosk"
  # idesk draws only PNG, so every picture a desktop launcher names is rendered once.
  chroot "$root" python3 - <<'PYTHON'
import glob, os, re, sys
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

os.makedirs("/usr/share/ck/icons", exist_ok=True)
theme = Gtk.IconTheme()
theme.set_search_path(["/usr/share/icons", "/usr/share/pixmaps"])
theme.set_custom_theme("Tango")
names = {"file": "text-x-generic"}
for path in glob.glob("/etc/skel/Desktop/*.desktop") + glob.glob("/usr/local/share/keeper/*.desktop"):
    for name in re.findall(r"^Icon=([^/\n]+)$", open(path, encoding="utf-8").read(), re.M):
        names[name] = name
for out, name in names.items():
    # A theme lacks the odd picture (Tango has no network settings one); the admin then gets the settings gear.
    # One name at a time: a list is searched theme by theme, so Tango's gear beat the app's own hicolor picture.
    flags = Gtk.IconLookupFlags.FORCE_SIZE
    info = theme.choose_icon([name], 48, flags) or theme.choose_icon(["preferences-system"], 48, flags)
    if info is None:
        sys.exit(f"ERROR: no picture for the desktop icon {name}")
    info.load_icon().savev(f"/usr/share/ck/icons/{out}.png", "png", [], [])
PYTHON
}

# add_fluxbox_menu_item ROOT DESKTOP_FILE MENU: a Start menu entry for an app the admin added to the image.
add_fluxbox_menu_item() {
  local file=$1/usr/share/applications/$2 name command
  if grep -qE '^(NoDisplay|Terminal)=true' "$file"; then return 0; fi
  name=$(sed -n 's/^Name=//p' "$file" | head -n 1 | tr -d '()\134')
  command=$(sed -n 's/^Exec=//p' "$file" | head -n 1)
  command=${command//'%c'/"\"$name\""} # %c stands for the program's name; the other codes have no value here
  # shellcheck disable=SC2001 # a pattern per field code, which ${var//} cannot express without extglob
  command=$(sed 's/ *%[a-zA-Z]//g' <<<"$command" | tr -d '{}')
  sed -i '/^\[end\]/d' "$3"
  printf '  [exec] (%s) {%s}\n[end]\n' "$name" "$command" >>"$3"
}
