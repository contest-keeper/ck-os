# Image profiles

**In short:** Keeper OS is built from **Debian 13**, and that is the only profile. The Ubuntu and Linux Mint
profiles were removed (#338): production releases are Debian only, for licence and trademark reasons
([licences.md](licences.md)).

`tools/build-image --profile debian` (the default) builds the image. A profile is a folder
`image/profiles/NAME/` with:

- `profile.sh`, read by the build: the suite, the archive snapshot it pins, the kernel and desktop packages and
  apt options;
- `SOURCE-OFFER.txt.in`, the written offer for the source code, copied into each build;
- `rootfs/`, files that only this family needs.

| Profile | State | Boot test |
|---|---|---|
| `debian` (Debian 13) | built and published | CI: UEFI, Secure Boot and BIOS (`keeper-image.yml`, and `image-profiles.yml` on every pull request that touches profiles, `tools/build-image` or `tools/qemu-smoke`). Protected variants: UEFI only. |

## Adding a profile

A new profile is done when its row in the `image-profiles.yml` matrix is green: the image is built with the CI
test key and `tools/qemu-smoke` boots it in UEFI, Secure Boot and BIOS. Booting a real laptop stays a hardware
step for a person. A release may only publish `debian`: `tools/publish-image` refuses any other profile.

A family that does not use apt (Fedora, for example) needs more than a profile: `tools/build-image` relies on
`mmdebstrap`, `dpkg`, Debian's GRUB paths and Debian package names. It would need its own build script that
shares only the partition layout, the Keeper files (`image/patch/rootfs`, `image/keeper/rootfs`) and the final
checks.
