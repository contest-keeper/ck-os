#!/usr/bin/env bash
# Experimental light image: the Debian profile with IceWM in place of the Xfce desktop. For tools/build-image.
# The image builder consumes the variables assigned by this sourced file.
# shellcheck disable=SC2034

# shellcheck source=../debian/profile.sh
# shellcheck source-path=SCRIPTDIR
source "$(dirname "${BASH_SOURCE[0]}")/../debian/profile.sh"

configure_debian_light_profile() {
  configure_debian_profile
  BROWSER=firefox
  BROWSER_PACKAGES=
  # IceWM draws the taskbar and menu; idesk the desktop icons (it has no file manager or "create launcher" menu);
  # dex runs the autostart entries and dunst shows notifications, which a bare window manager does neither of.
  # x11-utils has xdpyinfo: without it ck-recorder never sees the screen and records nothing.
  DESKTOP_PACKAGES=icewm,icewm-common,idesk,dex,dunst,volumeicon-alsa,alsa-utils,x11-xkb-utils,x11-utils,adwaita-icon-theme,systemd-zram-generator
  DESKTOP_PACKAGES+=,lightdm,lightdm-gtk-greeter,xserver-xorg,xterm,dbus-user-session,fonts-dejavu-core
  PANEL_PACKAGES=
  SESSION_PACKAGE=icewm
  WITH_JVM=0
  # No manuals and only English and Romanian translations. dpkg keeps these rules in the image, so security
  # updates do not bring the files back. Every copyright file stays: the licences ask for it.
  local rule
  for rule in 'exclude=/usr/share/man/*' 'exclude=/usr/share/info/*' \
    'exclude=/usr/share/doc/*' 'include=/usr/share/doc/*/copyright' \
    'exclude=/usr/share/locale/*' 'include=/usr/share/locale/locale.alias' \
    'include=/usr/share/locale/en*' 'include=/usr/share/locale/ro*'; do
    APT_PROFILE_OPTIONS+=("--dpkgopt=path-$rule")
  done
}

# finish_debian_light ROOT: what the payload copy cannot express.
finish_debian_light() {
  local root=$1 lnk icon
  chmod 0755 "$root/etc/X11/icewm/startup" "$root/usr/local/bin/ck-recording-badge" "$root/usr/local/bin/ck-power"
  ln -sfn /usr/lib/firefox/browser/chrome/icons/default/default48.png "$root/usr/share/pixmaps/ck-firefox.png"
  # idesk cannot draw SVG, so our two pictures are turned into PNG.
  chroot "$root" python3 -c 'import gi; gi.require_version("GdkPixbuf", "2.0"); from gi.repository import GdkPixbuf
for name in ("ck-messages", "ck-refresh"):
    svg = "/usr/share/icons/hicolor/scalable/apps/%s.svg" % name
    GdkPixbuf.Pixbuf.new_from_file_at_size(svg, 48, 48).savev("/usr/share/pixmaps/%s.png" % name, "png", [], [])'
  # A guard: idesk shows nothing for a missing or SVG picture, so the contestant would not find the program.
  for lnk in "$root"/etc/skel/.idesktop/*.lnk; do
    icon=$(sed -n 's/^ *Icon: //p' "$lnk")
    if [[ $icon == *.svg ]] || ! chroot "$root" test -s "$icon"; then
      echo "ERROR: the desktop icon $icon of ${lnk##*/} is missing or is an SVG" >&2
      return 1
    fi
  done
}

# add_light_unlock_icon ROOT: the admin's way back after a Hub lock, as on the Xfce desktops.
add_light_unlock_icon() {
  cat >"$1/home/admin/.idesktop/unlock.lnk" <<'EOF'
table Icon
  Caption: Unlock contestant screen
  Command: xterm -T "Unlock Contestant Screen" -hold -e sudo systemctl start ck-screen@unlock.service
  Icon: /usr/share/pixmaps/ck-messages.png
  Width: 48
  Height: 48
  X: 220
  Y: 30
end
EOF
  chroot "$1" chown admin:admin /home/admin/.idesktop/unlock.lnk
  cat >"$1/home/admin/.idesktop/settings.lnk" <<'EOF'
table Icon
  Caption: Stick settings
  Command: /usr/local/bin/ck-admin-settings
  Icon: /usr/share/pixmaps/ck-messages.png
  Width: 48
  Height: 48
  X: 220
  Y: 130
end
EOF
  chroot "$1" chown admin:admin /home/admin/.idesktop/settings.lnk
}

# add_light_menu_item ROOT DESKTOP_FILE MENU: a start menu entry for an app the admin added to the image.
add_light_menu_item() {
  local file=$1/usr/share/applications/$2 entry name command
  entry=$(awk '/^\[Desktop Entry\]/{in_entry=1; next} /^\[/{in_entry=0} in_entry' "$file")
  if grep -qE '^(NoDisplay|Terminal)=true$' <<<"$entry"; then return 0; fi
  name=$(sed -n 's/^Name=//p' <<<"$entry" | head -1 | tr -d '"')
  command=$(sed -n 's/^Exec=//p' <<<"$entry" | head -1)
  if [[ -z $name || -z $command ]]; then return 0; fi
  command=${command//'%c'/"\"$name\""} # %c stands for the program's name; the other codes have no value here
  # shellcheck disable=SC2001 # a pattern per field code, which ${var//} cannot express without extglob
  command=$(sed 's/ *%[a-zA-Z]//g' <<<"$command")
  printf 'prog "%s" - %s\n' "$name" "$command" >>"$3"
}
