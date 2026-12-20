# Base images

**In short:** a Keeper OS image is built from Debian 13 by `tools/build-image`, the same way in CI and on a
developer's PC. Disk images are never stored in Git. The image that is published is built in CI, and the Hub
serves it; Forge writes it to sticks.

## Build an image

Needs root, a Linux kernel with loop devices, and `mmdebstrap`, `sfdisk`, `losetup`, `mkfs.vfat`, `mkfs.ext4`,
`zstd` and `tar`. Run it in WSL2 (as root, for example `wsl -u root`) or on a Linux CI runner. The Debian archive
keyring must be on the build host, or set `CK_DEBIAN_KEYRING` to a checked keyring file. `sudo` drops environment
variables, so pass them through `env`:

```bash
pwsh tools/build-agent.ps1        # on Windows, writes dist/ck-agent (or pass --agent FILE)
# a test image: serial console for qemu-smoke, CI test keys for signed settings; never publish it
sudo env CK_DEBIAN_KEYRING=/path/to/keyring.gpg tools/build-image --out build-test --serial-console \
  --config-public-keys tools/ci-test-config-keys
tools/qemu-smoke build-test/keeper-os-*.img all
```

Outputs in `--out`: `keeper-os-<version>.img`, `.img.zst` with `.sha256`, `keeper-os-<version>.packages.txt`
(every installed package and its version) and `keeper-os-<version>.rootfs.sha256` (see Reproducibility).

### Two ways to build it

**CI (the image that is published).** `.github/workflows/keeper-image.yml` builds the static agent, runs
`tools/build-image` with `--config-public-keys tools/ci-test-config-keys --serial-console`, and boots the result
in UEFI, Secure Boot and BIOS with `tools/qemu-smoke ... all`. That smoke image carries a CI test key and a serial
console, so it is never published. When publishing is enabled (variable `CK_IMAGE_PUBLISH_ENABLED`) or the run is
for a release tag, the workflow builds the image again with the Hub's public keys from the variable
`CK_CONFIG_PUBLIC_KEYS` (the build fails without them or with the CI test key). It always checks the files and
the Hub manifest with `tools/publish-image`, and uploads them only when `CK_IMAGE_PUBLISH_ENABLED` is `true`. The
Hub serves that image and Forge writes it to sticks.

**Local, for developers.** Run `tools/build-image` in WSL2 or on Linux as above. `--agent FILE` names the agent
(default `dist/ck-agent`), `--config-public-keys FILE` the keys that sign stick settings (a release agent refuses
to apply settings without them; use `tools/ci-test-config-keys` for tests), `--debug-login` gives root an empty
password and `--serial-console` adds the serial console, both only for `tools/qemu-smoke IMAGE checks`. Do not
dispatch the CI workflow to test a change: it can publish. Build and boot locally.

### Pinned packages

Packages come from `https://snapshot.debian.org/archive/debian/<CK_SNAPSHOT>` (suite `trixie`, with `-updates`)
and the matching `debian-security` snapshot. `CK_SNAPSHOT` (a default is in `image/profiles/debian/profile.sh`,
format `YYYYMMDDTHHMMSSZ`) is the only setting that moves the package set: change it on purpose to take newer
security fixes. `CK_MIRROR` and `CK_SECURITY_MIRROR` replace the URLs and make the build unpinned.

### Reproducibility

Fixed: `SOURCE_DATE_EPOCH` (the snapshot time), GPT disk and partition GUIDs, FAT serials, ext4 UUID, hash seed and
creation time, file mtimes (clamped), `/etc/machine-id` (empty), logs and the ldconfig cache (removed).

Check: build twice and compare `keeper-os-<version>.rootfs.sha256`. It is the SHA-256 of a sorted tar of the root
filesystem (names, modes, owners, mtimes, contents). Equal values mean the same root filesystem.

Allowed differences (not part of the root filesystem hash, so not guaranteed identical):

- The ESP (`EFI` partition) contents: file timestamps written by `grub-install`.
- The `.img` and `.img.zst` file hashes as a whole. Not yet checked; do not rely on them being equal.
- Free-block contents and the ext4 journal.

Not covered: a different `CK_SNAPSHOT`, a different host `mmdebstrap` or `tar` version, or a custom `CK_MIRROR`.

Also fixed: the password change dates of the contestant and admin accounts; removed: doc-base's index (it holds
build times). **Left out of the hash:** `/etc/ssl/certs/java/cacerts`, the Java certificate store, which holds a
timestamp per entry. It stays in the image and the stick's own CA is added to it at first boot.

Reproducibility was last checked on the old Ubuntu build (2026-11-18). **Open:** repeat the two-build comparison on
the Debian build.

### Boot support

The image boots three ways: UEFI, UEFI with Secure Boot (Debian's signed shim, GRUB and kernel) and legacy BIOS
(GRUB in the BIOS boot partition). `tools/qemu-smoke IMAGE [uefi|secureboot|bios|all]` boots a copy in QEMU and waits
for the login prompt on the serial console; the Secure Boot mode also needs the kernel line "Secure boot enabled".
So build test images with `--serial-console`, and `--debug-login` (an empty root password) for the checks below.
Never ship either: a published image has no serial console and a hidden GRUB menu, and `tools/publish-image`
refuses images built with them. Every image boots with `lockdown=integrity`.

Acceleration is KVM on Linux and in CI, WHPX on Windows (Git Bash with a Windows QEMU), else slow emulation
(`QEMU_ACCEL` overrides it).

### What the image contains

From Debian: a Fluxbox desktop (tint2 bar, idesk icons) with LightDM, Chromium, `build-essential` (gcc, g++), OpenJDK 21, Python 3,
Code::Blocks, gdb, clangd, Squid with TLS interception, nftables and firmware for common graphics and Wi-Fi chips.
Not installed: `cups` (the build stops if it appears) and snap.

Four programs are not usable from Debian, so they are downloaded as exact files, pinned by URL and SHA-256 in
`tools/build-image` (a mismatch stops the build; the files are cached in `~/.cache/ck-os-build`):

| Program | Version | Why |
|---|---|---|
| VSCodium | 1.143.17232 (the project's deb; MIT, not Microsoft's VS Code) | not in Debian |
| clangd extension | 0.6.0 (Open VSX, MIT) | C and C++ support without a Microsoft-only extension |
| Native Debug extension | 0.27.0 (Open VSX, public domain) | F5 debugging with the image's gdb |
| Kotlin compiler | 2.4.21 (JetBrains' zip, in `/opt/kotlinc`) | Debian's kotlin is very old |

VSCodium starts with telemetry, updates, extension auto-update and the built-in AI assistant off
(`image/keeper/rootfs/etc/skel/.config/VSCodium/User/settings.json`). `ck-toolchains --run` (in the image) compiles
and runs a small program in C, C++, Java, Python and Kotlin and prints one line per language.

### Checks in the guest

`tools/qemu-smoke IMAGE perf` (same build) prints boot times, memory, stick traffic and program start times with the disk slowed to stick speed; CI runs it for the Debian image. Program start times come twice: `launch-warm`/`timed-warm` with what `ck-warm-up.service` read into memory before the login screen (the first start a contestant sees on a machine with enough memory), then `launch`/`timed` with empty caches.

`tools/qemu-smoke IMAGE checks` logs in on the serial console of a `--debug-login` image and checks: network lock,
Squid, capture (fail closed and 40 parallel requests), the contestant's autologin session, the polkit rule (with a
control), group membership and sudo, the browser (starts, trusts the stick's CA), the five
languages, the three IDEs, and the Java store. It needs internet. `CK_SMOKE_LOG` keeps the serial log and
`CK_SMOKE_EXTRA` runs one more command, for looking into a failure.

## The old contest image (ICPC-based)

Before Keeper OS was built from a distribution, the agent was added to an existing contest image with
`tools/patch-image.ps1`. That image (29.9 GB, Ubuntu 24.04) is not distributed and has no `CKCONFIG` partition;
Forge still writes settings for it on the EFI partition. Always patch a copy, never the original.

### ck-os-base (2026-11-12)

| | |
|---|---|
| File | `C:\rcpc-test\ck-os-base.img` (29,884,416,000 bytes) |
| SHA-256 | `34f4dbaa905b74c80212868053eed75128d30d93d18a2a64ff66c773b0ef8dee` |
| Made from | `C:\rcpc-test\test-copy.img`, a copy of the contest image as it was on 2026-11-12, including a leftover `ck/config.json` (`{"team":"manual test"}`) on its EFI partition (SHA-256 `f924caf11ee693e64316b20c9ef7690d70396371985e677279445b41e451576b`) |
| Made with | `pwsh tools/patch-image.ps1 -Image C:\rcpc-test\ck-os-base.img` and the agent built by `tools/build-agent.ps1` |
| Patch | ck-os commit that added this file; image stamp `ck-os-base development (Contest Keeper reference patch)` |

Checked after patching:

- The patch script read every installed file back from the image and reported "Patch applied and verified".
- `e2fsck -fn` on the root filesystem is clean.
- `/usr/local/bin/ck-agent` is root-owned, mode 0755 and identical to `dist/ck-agent`.
- `ck-recorder.service` and `ck-config.service` are enabled.

Known problem: the leftover `ck/config.json` has no `schema`, so on an unconfigured stick `ck-agent apply-config` exits 1 instead of 3. A stick made by Forge overwrites it.

The hash is only a record of this exact file; patching the same
source again gives a different hash if any timestamp or free block differs.
