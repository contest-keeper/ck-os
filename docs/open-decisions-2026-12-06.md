# Open decisions from the 2026-12-06 review

Findings that need a product or design decision, a VM, or a signing secret, so the review fixes did not change them.
Each line says what is known and what is needed. The fixes that were made are in the pull requests of that day.

| Item | What is known | Needed to decide or finish |
|---|---|---|
| Published image has no read-only root, verity or signed boot image (M4) | `keeper-image.yml` builds the published image without `--read-only-root`, `--verity` and `--uki-key`, and the smoke test boots a different build. The key list on the image can be replaced offline. | A CI signing secret and a MOK step; then add the flags to the second build and boot it in the smoke test. Until then the product docs must say that physical access defeats every local control. |
| `allow_other_wifi` lets the contestant set DNS (M5) | With the setting on, a connection the contestant adds can carry its own `ipv4.dns`, and Squid resolves through it. A DNS server of the contestant's choice can answer any allowed name with its own address. | Decide whether to drop the option, document it as "turns the DNS lock off", or pin DNS. Needs a VM check of what `settings.modify.own` allows. |
| Dedicated `ck-capture` user | The service is sandboxed (see `docs/capture.md`) but runs as root. The queue is root-only and shared with `ck-uplink`. | A group-shared queue, a group-readable Squid log, a migration of files already on a stick, and a VM run. |
| Disk filled to stop recording and events | The recorder now measures free space including the root reserve, which helps but does not stop a contestant who fills the whole disk. | A user quota on the filesystem that holds `/home` (`usrquota` plus `setquota` in `ck-team-reset` and at first boot). Needs a VM. |
| Plain `http://` through Squid, Firefox `HttpsOnlyMode` | Squid allows plain http to an allowed name. Refusing it needs a Firefox HTTPS-only policy as a pair, and changes what a contestant sees for a typed address. | Product decision. |
| Retire the image patch path | `apply-to-image.sh` now installs the Hub keys, but it still lacks what `tools/build-image` does (polkit check, verity). About 1 400 lines. | Decide whether organisers still use it. |
| Agent built three times (L3) | `keeper-image.yml`, `release.yml` and `pr.yml` each build the agent, so the one in the patch and the one in the image can differ byte for byte. | Build once and pass the artifact between jobs; a CI change that needs a release run to verify. |
| Recorder start delay (L11) | A contestant can reboot and lose up to a minute of recording each time. | Choose a shorter default while a contest is running. |
| `count_pending` reads the whole queue directory (L9) | Fine at today's event rates. | A counter in `state.json` if event rates rise. |
