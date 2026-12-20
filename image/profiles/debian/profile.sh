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
  # x11-utils is only recommended by Debian's desktop packages; ck-recorder finds the screen with its xdpyinfo.
  # xfce4-notifyd too: without it no pop-up, such as a new message from the organisers, is shown.
  DESKTOP_PACKAGES=x11-utils,xfce4-notifyd,xfce4-session,xfce4-panel,xfce4-settings,xfce4-whiskermenu-plugin,xfdesktop4,xfwm4,thunar,lightdm,lightdm-gtk-greeter,xserver-xorg,xterm,dbus-user-session,fonts-dejavu-core
  # Compressed swap in memory, set up from /etc/systemd/zram-generator.conf.
  DESKTOP_PACKAGES+=,systemd-zram-generator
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
