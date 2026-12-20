# Testing a stick image in a VM

**In short:** two tools boot an image in a virtual machine so nobody has to find a laptop. In CI,
`tools/qemu-smoke` boots every Keeper OS build (UEFI, Secure Boot and BIOS) and runs the checks. On a developer
PC, `ck-vmtest` boots one configured stick image and checks that the organizer's settings were applied.

## ck-vmtest

`ck-vmtest` boots a stick image in QEMU and says PASS or FAIL. Run it after every change to the image
patch, the agent or the settings format. It takes about 25 seconds with acceleration.

### What it checks

1. It reads the settings on the image's `CKCONFIG` partition, so use a stick image made in the Keeper Forge
   window, or one whose settings were changed with `ck-forge image configure`.
2. It boots the image headless. The image is opened with `snapshot=on`, so the test never changes it.
3. The machine is told it is a test machine through an SMBIOS OEM string (`ck-selftest=1`). On such a
   machine `ck-selftest.service` runs `ck-agent self-test` and writes a JSON report to the serial port.
   A real stick never has the string and prints nothing.
4. The report comes from the system's own files and from `systemctl`, not from the settings file. It is
   compared with the settings in the image:
   - stick id, team, site, recording mode and allowed sites are what the settings say;
   - the computer name, in `/etc/hostname` and on the running machine;
   - the Firefox bookmarks and home page, the welcome text and the wallpaper, when the settings
     choose them;
   - the root-only copy of the settings matches its stored hash;
   - `ck-config` is active and enabled, `ck-recorder` is enabled (and active unless recording is off),
     `ck-uplink` is enabled (and active when the settings name a server), `ck-netlock` is active and
     enabled.

Exit code 0 is PASS, 1 is FAIL with the reasons listed, 2 means the test could not run (no QEMU,
unreadable image) so nothing is known about the image.

### Run it

```powershell
cargo run -p ck-vmtest -- --image C:\rcpc-test\my-stick.img --out C:\rcpc-test\vmtest-result
```

Needs QEMU with WHPX (`C:\Program Files\qemu`; pass `--qemu` for another place, `--accel tcg` where
WHPX is missing, which is much slower). Keep the image on `C:`.

The result folder gets `report.json` and `serial.log`. When the test fails, it also gets
`screenshot.png` of what the machine shows, which tells a hung boot from a wrong setting.

## Check a Hub screen lock

Use a configured Keeper OS VM with the test contest's `admin` password set. Send **Lock** from the
Hub and confirm the LightDM greeter takes over while the contestant's work stays in its original
session. Send **Unlock** and confirm that session and its open applications return.

Repeat **Lock** to test local recovery. Sign in to LightDM as `admin`, open **Unlock Contestant
Screen** from the desktop, and enter the same password at the sudo prompt. On an authenticated
admin console, the equivalent command is `sudo systemctl start ck-screen@unlock.service`.
The contestant's applications pause until the session resumes.


## Make a test image

Build the agent (`pwsh tools/build-agent.ps1`, which writes `dist/ck-agent`), then build an image as root on Linux
or in WSL2 with the keys that sign your test settings: `sudo tools/build-image --out build-test --config-public-keys
<keys file>` (`tools/ci-test-config-keys` for settings signed with the CI test key; a release agent applies no
settings without keys). Make a stick image from it in the Keeper Forge window and give that to `ck-vmtest`. To change only the settings of a stick image you already
have: `ck-forge image configure <stick image> --profile p.json`.

## In CI

`image-profiles.yml` builds the `debian` profile and boots it with KVM in QEMU through `tools/qemu-smoke`: UEFI,
Secure Boot and BIOS for the normal image, with the checks suite (CK1 and up). The protected variants are booted
by UEFI only ([protected-image.md](protected-image.md)). `keeper-image.yml` builds and boots the image that is
published.

## Not tested yet

- Any boot on real hardware: UEFI, UEFI with Secure Boot and legacy BIOS for the normal image; UEFI and UEFI with
  Secure Boot for the protected image.
- Shim with a MOK entry: the protected-image test puts the certificate in the firmware's db instead.
- The published image built protected, with the signing key as a CI secret.
- `ck-vmtest` in CI: it needs a configured stick image and virtualization, so it runs on a developer PC.

Manual proofs of the network lock and the locked boot menu, made on the old ICPC-based image in November 2026,
are in the git history of this file.
