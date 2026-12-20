# Admin on the stick

**In short:** an organizer can sign in on the stick itself as `admin`, with the password set in Forge, to fix
Wi-Fi or Bluetooth on the spot. There is no remote access to a stick.

## Logging in

1. In the contestant's session open the application menu and choose **Switch User** (it runs `dm-tool switch-to-greeter`,
   set in `image/keeper/rootfs/etc/xdg/xdg-xubuntu/xfce4/whiskermenu/defaults.rc`). The contestant's session stays
   open behind the greeter.
2. The greeter hides the user list (`greeter-hide-users=true` in `50-ck.conf`), so it shows a login field. Type `admin`
   and the password the organiser set in Forge (`admin_password_hash`; without one the account is locked and cannot log in).
3. This also works while the Hub has locked the screen: `ck-screen pam` lets `admin` through and nobody else.

The contestant cannot become admin: the account has a password, the D-Bus rule `ck-lightdm.conf` stops the contestant from
switching straight into an open admin session, and there is no TTY switch (threat row 11).

## Stick Settings

The admin's Desktop has **Stick Settings** (`ck-admin-settings`): shows Wi-Fi and Bluetooth state, scans for networks,
saves one (with its password) as the system connection `ck-wifi-local`, blocks or allows Bluetooth, and resets.
A change lasts across reboots until **Reset to signed settings**. The signed settings from Forge stay the default.
The Hub only views these; it never changes them.

Overrides contract (root-only folder `/var/lib/ck/overrides`, mode 0700):

- `block_bluetooth`: `true` or `false`. At boot it beats `block_bluetooth` of the signed settings.
- `wifi`: a marker. The network is the NetworkManager connection `ck-wifi-local` (autoconnect priority 100, above `ck-wifi`).
- Reset deletes both files and `ck-wifi-local`, then sets Bluetooth as the signed settings say.

On an image built with `--read-only-root`, `/var` lasts across reboots but `/etc` is a memory layer: the Bluetooth choice is kept, while the
saved Wi-Fi network (`/etc/NetworkManager/system-connections/ck-wifi-local.nmconnection`) is gone after a restart.
