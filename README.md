<p align="center">
  <img src="docs/brand/logo.svg" width="96" height="96" alt="Contest Keeper logo">
</p>

<h1 align="center">Keeper OS</h1>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-b7410e?style=flat-square&logo=rust">
  <img alt="Platform: x86-64 USB boot" src="https://img.shields.io/badge/platform-x86--64%20USB%20boot-2f7bf5?style=flat-square">
  <img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-3a3a3a?style=flat-square">
  <img alt="Status: work in progress" src="https://img.shields.io/badge/status-work%20in%20progress-d69e2e?style=flat-square">
  <a href="https://github.com/contest-keeper/ck-os/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/contest-keeper/ck-os?style=flat-square"></a>
  <a href="https://coderabbit.ai"><img alt="Reviewed by CodeRabbit" src="https://img.shields.io/coderabbit/prs/github/contest-keeper/ck-os?style=flat-square&label=Reviewed%20by%20CodeRabbit&logo=coderabbit"></a>
<a href="https://sonarcloud.io/project/overview?id=contest-keeper_ck-os"><img alt="Quality gate" src="https://img.shields.io/sonar/quality_gate/contest-keeper_ck-os?server=https%3A%2F%2Fsonarcloud.io&style=flat-square&logo=sonarcloud"></a>
</p>

<p align="center">
  <a href="https://github.com/contest-keeper/ck-forge/releases/latest">Get it with Keeper Forge</a> &middot;
  <a href="#how-it-fits">How it fits</a> &middot;
  <a href="https://github.com/contest-keeper/ck-forge">Keeper Forge</a> &middot;
  <a href="https://github.com/contest-keeper/ck-hub">Keeper Hub</a> &middot;
  <a href="https://github.com/contest-keeper">Contest Keeper</a>
</p>

**Where to get it:** you do not download Keeper OS from GitHub. Organizers sign in to
[Keeper Forge](https://github.com/contest-keeper/ck-forge/releases/latest), which downloads a Keeper OS image
from the Hub and writes it to USB sticks. The files on this page are for developers and image builders.

Keeper OS is the bootable contest environment for
[Contest Keeper](https://github.com/contest-keeper). It is a disk image built from stock Ubuntu
(Debian and Linux Mint profiles can be built too), with a Rust agent, `ck-agent`, that applies the
organizer's settings at boot, reports to Keeper Hub and tells it about logins and submissions on
Codeforces and vJudge. A patch can add the agent to an existing Linux contest image instead. It
targets x86-64 PCs booting from USB.

It is for contest organizers who want contestants to work on a known, locked-down system. It is a work in
progress: see [Known limits](#known-limits) before relying on it.

<p align="center">
  <img src="docs/images/os-desktop.png" width="720" alt="The Keeper OS desktop at start, with icons for Home, Refresh Connection, Code::Blocks, VSCodium, Messages and Firefox and a welcome window saying that the screen is recorded">
  <br>
  <img src="docs/images/os-editor.png" width="720" alt="Code::Blocks on Keeper OS with a short C++ program and a terminal window showing its output, 42">
  <br>
  <sub>The desktop in a virtual machine, with sample code.</sub>
</p>

## On the stick

- A desktop with Firefox, Code::Blocks and VSCodium (with run and debug buttons), and C, C++,
  Java, Python and Kotlin.
- A network lock and a proxy: the contestant reaches only the allowed sites, and the organizer
  can add sites from the Hub.
- The organizer's settings, applied at boot: computer name, wallpaper, bookmarks, welcome text,
  files on the desktop and in Documents, Wi-Fi, USB storage and Bluetooth blocks, screen recording.
- The team is asked for its name on the first start and can exchange messages with the organizers.
- From the Hub the organizer can send a message, lock or unlock the screen, take a screenshot,
  start or stop the recording and shut the computer down.

## How it fits

```mermaid
flowchart LR
    Forge["Keeper Forge"] -->|writes| Stick["USB stick<br/>Keeper OS + ck-agent"]
    Forge -->|registers sticks| Hub["Keeper Hub"]
    Stick -->|signed reports| Hub
    Hub -->|commands| Stick
    Stick -->|submissions| Judge["Judge<br/>Codeforces, vJudge"]
    Judge -->|submission list| Hub
```

[Keeper Forge](https://github.com/contest-keeper/ck-forge) prepares the sticks,
[Keeper OS](https://github.com/contest-keeper/ck-os) runs on them,
[Keeper Hub](https://github.com/contest-keeper/ck-hub) collects what they report and compares it with
the judge. They share the code in [ck-protocol](https://github.com/contest-keeper/ck-protocol); the Hub is
deployed with [ck-infra](https://github.com/contest-keeper/ck-infra).

## Boot, and the Hub going away

```mermaid
sequenceDiagram
    participant S as USB stick
    participant H as Keeper Hub
    Note over S: Boot: network lock, then the settings
    S->>H: signed heartbeat
    H-->>S: commands
    S->>H: signed events
    Note over H: Hub cannot be reached
    S-xH: heartbeat fails
    Note over S: Events wait on the stick.<br/>It retries less often and<br/>tells the contestant if it lasts.
    Note over H: Hub is back
    S->>H: heartbeat
    S->>H: waiting events, oldest first
```

The network lock is loaded before the network comes up, and the proxy's list of sites is on the stick, so
neither depends on the Hub.

## Use

1. Make a stick with [Keeper Forge](https://github.com/contest-keeper/ck-forge): it puts the organizer's
   settings on the image and writes it.
2. Start the computer from the USB stick, using the computer's boot menu.
3. The team gives its name on the first start. The organizer sees the stick in the Hub, if the settings
   name one.

The settings live on the stick's `CKCONFIG` partition; their format is in
[ck-protocol](https://github.com/contest-keeper/ck-protocol/blob/develop/docs/ckconfig.md).

## Security and privacy

- Contact for privacy, security, legal matters and abuse: [support@contestkeeper.com](mailto:support@contestkeeper.com).
- The contestant reaches the network only through the stick's proxy, and only the allowed sites.
- To see logins and submissions, the proxy **opens the HTTPS traffic to the allowed sites** on the stick.
  Other sites are refused.
- A stick with a Hub sends: heartbeats (computer name, team, site, uptime, recorder state), Codeforces and
  vJudge logins and submissions (a hash and the size of the source, not the source), the addresses of pages
  loaded through the proxy, the team name, messages to the organizers and a screenshot when the organizer
  asks for one. An address is sent without the part after `?`, and with `*` in place of any part of the
  path that is not plainly a page name or a number, and of everything after parts such as `reset` or
  `invite`. A secret that reads like ordinary words under another name would still be sent.
- **The screen is recorded by default** (low quality, kept on the stick). It is uploaded only if the
  organizer chooses so. A recording shows whatever was on the screen.
- Telling contestants, and having the right to record them, is the organizer's responsibility. The
  [contestant notice](https://github.com/contest-keeper/ck-website/tree/develop/docs/guides) is a draft that
  has had no legal review.
- Known threats to the contestant desktop: [docs/contestant-desktop-threats.md](docs/contestant-desktop-threats.md).

## Troubleshooting

| Problem | Check |
|---|---|
| The stick does not appear in the Hub | The settings name a Hub with an `https` address, the stick is registered there (Keeper Forge, **Add sticks to Hub**) and the computer has a network. As `admin`: `sudo journalctl -u ck-uplink`. |
| Allowed sites answer with an error | The proxy refuses to pass them unobserved when capture is down: `systemctl status ck-capture squid`. |
| The settings were not applied | `sudo journalctl -u ck-config`. A release build of the agent accepts settings only on an image with the public keys that sign them. |
| `apply-to-image.sh` refuses to run | It changes the image file itself: give it a copy and `--in-place`. |

## Known limits

- Not tested end to end on real contest hardware.
- Watching Kilonova is not built.
- Releases can be behind `develop`: parts of what is described here may not be in the latest release yet.

## What is here

- `crates/ck-agent`: the program on the stick. `apply-config` applies the settings from the
  `CKCONFIG` partition (`ck-config.service`), `uplink` sends signed heartbeats and queued events
  and runs the Hub's commands (`ck-uplink.service`), `capture` reads the proxy's traffic for
  logins and submissions (`ck-capture.service`), `upload-recordings` sends recorded clips
  (`ck-recording-upload.service`), `self-test` reports what was applied, for the VM test.
- `crates/ck-agent-config`, `crates/ck-agent-uplink`, `crates/ck-capture`, `crates/ck-selftest`:
  the libraries behind those commands.
- `crates/ck-vmtest`: boots a stick image in QEMU and says PASS or FAIL.
- `image/patch/`: the services, the network lock, the recorder and the welcome window, and the
  script that installs them and the agent into an existing image.
- `image/keeper/`: the desktop and system files of the images built from a distribution.
- `image/profiles/`, `image/protected/`: the [distribution profiles](docs/image-profiles.md) and
  the [protected, read-only image](docs/protected-image.md).
- `tools/`: `build-image` builds an image, `qemu-smoke` boot-tests it, `publish-image` publishes
  it.

Base images and virtual machine disks are not distributed in this repository.

## Download

Each release on the [releases page](https://github.com/contest-keeper/ck-os/releases/latest) has:

| File | What it is |
|---|---|
| `ck-os-patch.tar.gz` | The image patch with the agent inside (`ck-agent`) and the version label of that release in `rootfs/etc/ck/image-version`. Unpack it and run `bash apply-to-image.sh --in-place <copy of the base image> --agent ck-agent --config-public-keys <the Hub's public keys>`. Without the keys the stick applies no settings. |
| `ck-agent-linux-x64` | The static agent alone. |
| `THIRD-PARTY-LICENSES-ck-agent.txt` | The licences of the libraries in the agent. |
| `SHA256SUMS.txt` | The checksum of every file. |

The file names never change, so `.../releases/latest/download/<file>` always gives the newest
release. Check a download with `sha256sum -c SHA256SUMS.txt` and prove it came from this
repository's release workflow with `gh attestation verify <file> --repo contest-keeper/ck-os`.

Disk images are not files of a GitHub release. CI builds the Keeper OS images and, when
publishing is switched on, uploads them for the Hub to serve. The contest image that the patch was
written for (27.8 GiB) is not distributed. Always patch a copy of it.

## Build and run

See [docs/dev-setup.md](docs/dev-setup.md) for the toolchain. The agent for the stick is a static
Linux program:

```powershell
pwsh tools/build-agent.ps1                                   # writes dist/ck-agent
```

Build a Keeper OS image with it, as root on Linux or in WSL2 (the tools it needs are listed in
[docs/base-images.md](docs/base-images.md)):

```sh
sudo tools/build-image --out build
```

A release build of the agent applies settings only on an image that carries the public keys that
sign them (`--config-public-keys`).

Or patch an existing contest image:

```powershell
pwsh tools/patch-image.ps1 -Image C:\rcpc-test\copy.img      # a COPY of the contest image
```

The patch changes the image file itself, so `apply-to-image.sh` refuses to run without
`--in-place`: work on a copy and never on the original. Images made so far are listed in
[docs/base-images.md](docs/base-images.md).

## Testing

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
python3 -m unittest discover -s tests -v    # on Linux or WSL
```

The Python tests cover the patch script (against simulated filesystem tools), the image build
and the programs on the desktop; they do not modify a real image. Shell scripts are checked with
ShellCheck. CI builds images and boots them in QEMU with `tools/qemu-smoke`. Testing a configured
stick image with `ck-vmtest` is described in [docs/testing.md](docs/testing.md); it needs a large
image and runs on a developer machine, not in CI.

## Contributing

Read the [contribution guide](https://github.com/contest-keeper/.github/blob/main/CONTRIBUTING.md)
and [code conventions](https://github.com/contest-keeper/.github/tree/main/conventions)
before submitting changes. Report vulnerabilities using the
[security policy](https://github.com/contest-keeper/.github/blob/main/SECURITY.md).

## License

[Apache License 2.0](LICENSE).
