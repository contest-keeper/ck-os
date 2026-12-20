# Licences and trademarks for the Keeper OS image (draft, 2026-11-18)

Status: **draft for the owners to approve.** This is a summary of the published terms, read on 2026-11-18, not legal advice.
Where it matters, ask a lawyer or the vendor. The decisions it touches are 1 (the image is built in CI and downloaded), 6
(VSCodium and Code::Blocks only) and 14 (licence policy), in `sessions/DECISIONS.md` of the planning workspace.

## Legal review of 2026-12-10 (owner decisions)

- **Production releases are built from Debian only.** The Ubuntu and Linux Mint profiles have since been removed (#338). A production release carries no Debian logos or branding and the SPI
  non-endorsement notice in `SOURCE-OFFER.txt` (the Debian profile template, `image/profiles/debian/SOURCE-OFFER.txt.in`).
  `tools/publish-image` refuses to publish any other profile for a release. Required before the first production release,
  **not done yet:** an audit that no Debian logo or artwork is left in the Debian image (the build already names the system Keeper OS in `os-release`
  and GRUB).
- **Firefox is replaced by Chromium** (Debian main, BSD-3-Clause) on the Debian image. No branded Firefox in production releases.
- **Not built yet, required before the first production release:** the CI archive of the exact Debian source packages (see "Source
  offer") and the local CC BY-SA text inside the cppreference package (see "Attribution page").

## Policy (decision 14)

Our code stays Apache-2.0 and its dependencies stay permissive. In the image, GPL and LGPL software is welcome when it helps, as long as
we meet its conditions.

- **Our code:** stays Apache-2.0. Its Rust dependencies are limited to permissive licences (MIT, Apache-2.0, BSD, ISC and similar) by the
  `[licenses]` allow list in each repository's `deny.toml`, checked by `cargo deny` on every PR.
- **The image:** the Linux kernel, the GNU tools, Squid, XFCE and Code::Blocks are GPL or LGPL. We may use any such software, as a
  separate program that is never linked into our code, if we keep every notice and licence text and publish the source offer below.
- **Never in the published image:** anything proprietary or not redistributable. This is why the editor is VSCodium (MIT) and not
  Microsoft's VS Code binary, which is not GPL but a proprietary licence that forbids redistribution.
- **A new component** (a package, an editor, an extension) needs a licence check and a line in the table below before it is added.

Why this matters: decision 1 means **we publish** an image that contains other people's software. Publishing is redistribution,
which most licences allow only on conditions. An admin building an image for their own use is a different case.

## Summary

| Component | Licence | May we ship it in a published image? | What we must do |
|---|---|---|---|
| Debian packages (kernel, tools, desktop): the production base | Mostly GPL, LGPL, MIT and other free licences | Yes | Give source access (see "Source offer"). Keep notices |
| **The Debian name and logos** | Trademark of Software in the Public Interest, Inc. | Not to suggest endorsement | Keep the SPI non-endorsement notice in `SOURCE-OFFER.txt`; leave out Debian logos and artwork |
| Ubuntu packages (kernel, tools, XFCE); develop and private builds only | Mostly GPL, LGPL, MIT and other free licences | Yes | Give source access (see "Source offer"). Keep notices. Mind the trademark row below |
| **The Ubuntu name, logos and look** | Canonical trademark and IP policy | **Only unmodified Ubuntu may carry them** | Remove the trademarks from the modified image, or get Canonical's approval (see below) |
| **Visual Studio Code (Microsoft binary)** | Microsoft product licence | **No.** It forbids sharing, publishing or offering the software to others | Do not put it in the published image (see below) |
| VSCodium (VS Code built without Microsoft branding) | MIT | Yes | Keep the MIT notice. Extensions come from Open VSX, not the Microsoft marketplace |
| Linux Mint repository (`--profile mint` only; develop and private builds only) | Packages mostly GPL and similar; the Mint name and logo are trademarks | Nothing is installed from it by default; no Mint name, logo or artwork in the image | **Mint's trademark policy has not been read.** Read and approve it before any Mint package or branding is added |
| Code::Blocks | GPL v3 (SDK: LGPL v3) | Yes | Source offer, keep the notice and licence text |
| Debian desktop: Fluxbox (MIT), tint2 (GPL v2), idesk (BSD), dunst (BSD-3-Clause), dex and Thunar (GPL), volumeicon and hsetroot (GPL), xdotool (BSD-3-Clause), xinput (MIT), Tango icons (public domain) | As listed | Yes, all from Debian main | Source offer, keep the notices |
| Firefox | Mozilla (MPL 2.0 for the code, separate trademark policy) | Replaced by Chromium on the Debian image; no branded Firefox in production releases | Mozilla's policy needs prior written permission (trademark-permissions@mozilla.com) for branded Firefox with changed defaults, bookmarks or policies. |
| Chromium (Debian main) | BSD-3-Clause (plus the licences of its bundled parts, see its `copyright` file) | Yes: the browser of the Debian image | Keep the notices; managed policy goes in `/etc/chromium/policies/managed/` |
| clangd extension (`llvm-vs-code-extensions.vscode-clangd` 0.6.0), from Open VSX | MIT | Yes | Keep the MIT notice; pinned, SHA-256 checked, auto-update off |
| Native Debug extension (`webfreak.debug` 0.27.0), from Open VSX | Unlicense (public domain) | Yes | We patch `out/src/backend/linux/console.js` with `image/keeper/fix-debug-terminal.py` (terminal on the locked desktop); say so in the source offer |
| OpenJDK 21, Python 3, GCC, Kotlin | GPLv2 with Classpath exception, PSF, GPL with runtime exception, Apache 2.0 | Yes in general (the software only; the documentation packages are in the table at the end of this file) | Not checked in detail; keep notices, source offer |
| Keeper OS parts (ck-agent and the others) | Apache 2.0 (`LICENSE`) | Yes | Keep the licence file |

## Ubuntu name and modified images

What the Canonical policy (canonical.com/legal/intellectual-property-policy) says:

- Ubuntu may be redistributed **only where there has been no modification**. Unmodified installer images, packages and VM images are
  covered.
- A modified version may use the Ubuntu trademarks only if Canonical **approves, certifies or provides** it. Otherwise the trademarks
  must be removed and the binaries rebuilt from source.
- The policy sets no threshold for how much change is "modification", and it has no separate rule for remixes or derivatives.
  It is silent on the phrase "based on Ubuntu". Software for use with Ubuntu may refer to it, but must not suggest Canonical endorses it.
- Modifying Ubuntu for personal or internal use is allowed.

Consequence for us: the Keeper image changes the system (agent, units, lock, desktop), so it is a modified version. Until Canonical says
otherwise:

1. Do not call the image Ubuntu or use the Ubuntu logos. Our name for it is Keeper OS.
2. Remove Ubuntu branding from the image: the GRUB entry and theme, the boot splash, the wallpaper, `os-release` names and any
   `ubuntu-*` artwork or branding packages. Packages taken unchanged from the Ubuntu archive are not the problem; the trademarks are.
3. Describe it only in plain words such as "built from Ubuntu packages", in the documentation, not in the product name.
4. Ask Canonical in writing (the policy lists a contact for trademark questions) whether a locked-down, unbranded image built from the
   unmodified archive packages is acceptable. Keep the answer in this folder.

The admin building a stick on their own computer from the official cloud image (the Forge creator, now developer-only) is the
"personal or internal use" case. That is another reason to keep that path.

## Visual Studio Code: conflict with decision 6

The Microsoft VS Code licence says you may not "share, publish, rent or lease the software, or provide the software as a stand-alone
offering for others to use", and you may not remove Microsoft's notices. It says nothing about contests. A published image that
contains the Microsoft binary is "sharing", so **VS Code cannot be in the downloaded image.**

Options, in the order I would pick:

1. **VSCodium** instead of VS Code. MIT licence, same editor, no Microsoft telemetry or branding, so it also suits a locked contest
   stick. Costs: extensions come from Open VSX (the Microsoft marketplace may not be used with it), and the Microsoft C/C++ extension is
   not available, so C++ support would use open ones (clangd, for example). Contestants who know VS Code will find it nearly the same.
2. Drop it. Code::Blocks is enough for the five languages.
3. Have each admin add it on their own computer when making sticks. This keeps us from publishing it, but it is still the admin
   giving it to others, so it needs the same legal check, and the lock leaves no way to fetch it on the stick later.

**Decided (decision 6): VSCodium.** The image build installs VSCodium at a pinned version, preinstalls open extensions only (no
Microsoft-only ones), and disables any built-in AI assistant.

## GPL software (Code::Blocks and most of the system)

Redistribution is allowed if we:

- keep each package's copyright and licence notices (the system's `/usr/share/doc/*/copyright` files stay in the image);
- give source access: either ship the source or include a **written offer, valid for at least three years**, to provide it for the cost
  of distribution (GPL v2 section 3, GPL v3 section 6);
- add no further restrictions (our network lock and desktop settings are configuration, not a restriction on the licence's rights);
- state our changes to modified files (we modify configuration, not the programs).

### Source offer

`tools/build-image` writes a `SOURCE-OFFER.txt` from the profile's template (`image/profiles/<profile>/SOURCE-OFFER.txt.in`, or
`image/SOURCE-OFFER.txt.in`) next to every image and into `/usr/share/doc/keeper-os/`. It names the release and snapshot the image was
built from (the package list is in `keeper-os-<version>.packages.txt`), points to the snapshot source archive, and gives a contact
address. The Debian template also carries the SPI non-endorsement notice and the component notices.

**Not built yet, required before the first production release:** CI copies the exact Debian source packages (`.dsc`, `.orig.tar.*`,
`.debian.tar.*`) of every production release into a storage bucket and keeps them for at least three years, so the offer does not rest
on an upstream archive that may prune old versions. Until it exists, the template points only to snapshot.debian.org, and the offer
must not be changed to name a bucket that is not there.

## Not covered

- The exact licences of every installed package (the package list is in the build output).
- Per-country issues, export rules, and anything about the contestants' own code.
- JetBrains, NetBeans and Eclipse are out of scope (decision 6) and must not be in the Keeper image.

## Optional apps chosen by the admin

`tools/build-image --apps id,id` adds packages listed in `image/apps.tsv`. Each row is free software that Ubuntu ships as a deb, with
its licence, so the published image may carry it (decision 14). Add a row only after the licence check above.

`--local-deb FILE` installs a deb the admin supplies (JetBrains, Sublime Text, Microsoft VS Code and the like). We cannot redistribute
these, so the build refuses the flag when `GITHUB_ACTIONS` is set: they exist only in images an admin builds for their own use. This
needs decisions 6 and 14 amended by the owners; until then the published image still carries only the default set.

## Offline documentation packages for the stick

The contest stick can carry an offline library of language references. A package is published only when its row below says
**yes**. A row that says **not shipped** is left out on purpose. Read on 2026-12-08 from each project's own
pages. This is a summary of published terms, not legal advice.

| Package | Source read | Licence | May we put it on the stick? | Why, and what we must do |
|---|---|---|---|---|
| C and C++ reference (cppreference) | [FAQ](https://en.cppreference.com/w/Cppreference:FAQ), [CC-BY-SA text](https://en.cppreference.com/w/Cppreference:Copyright/CC-BY-SA), [archives page](https://en.cppreference.com/w/Cppreference:Archives); the [PeterFeicht fork](https://github.com/PeterFeicht/cppreference-doc) (repository and release v20250209 read, archive not opened) | CC BY-SA 3.0 Unported; the FAQ also names the GFDL (the linked text is 1.3). The fork's build scripts are GPL-3.0 | **yes** | The FAQ allows mirroring and copying. Keep the licence notice and a link back to cppreference.com on an attribution page inside the package (see below), and mark any change we make. Changed content must stay under the same licence. **Archive to use: the official HTML book of 2019-06-07 by default.** It is the one the cppreference archives page itself lists. It predates C++20 and C++23 pages, so the newer unofficial HTML book of 2025-02-09 is preferred if the build step (5a.3) opens it and confirms two things: the pages still carry the cppreference licence notice, and nothing was added under another licence. Its scripts being GPL-3.0 is not a problem, because they are a build tool and are not shipped on the stick (decision 14). Whichever archive is used, its version and URL go in the manifest |
| Python documentation | [download page](https://docs.python.org/3/download.html), [licence page](https://docs.python.org/3/license.html) (3.15 HTML archive listed there; the archive itself was not downloaded) | Python Software Foundation License v2; code examples are also under the Zero-Clause BSD licence (since 3.8.6) | **yes** | Keep the PSF licence text and the line "Copyright © 2001 Python Software Foundation; All Rights Reserved" with the package. If we change the content, add a short summary of the changes. Zero-Clause BSD needs no notice |
| Kotlin documentation and standard library reference | [kotlin-web-site repository](https://github.com/JetBrains/kotlin-web-site) and its LICENSE, [Kotlin repository](https://github.com/JetBrains/kotlin) and its `license` folder, the footer of kotlinlang.org | The two repositories are Apache-2.0. The site footer says Kotlin is licensed under Apache 2. **No page says which licence covers the published documentation text or the generated API reference** | **not shipped (decision 2026-12-08)** | There is no official offline copy, and the site's own build needs a private JetBrains package registry, so we cannot rebuild the documentation site. The documentation source is inside an Apache-2.0 repository, which points to yes, but nothing states it for the text itself, and trademarks and logos are not licensed. A possible route is a reference built with Dokka from a tagged Kotlin source release (Apache-2.0); Dokka's own output notices were not checked. An owner decides whether that route, written confirmation from JetBrains, or dropping Kotlin is acceptable |
| Java SE API documentation from Oracle | [Oracle documentation redistribution policy](https://www.oracle.com/java/technologies/redistribution-policy.html), [legal notices of the Java SE 21 documentation](https://docs.oracle.com/en/java/javase/21/docs/legal/copyright.html) | Oracle's terms | **no** | The policy says the Java SE API specification is not redistributable, apart from at most 10 unaltered screenshots, and that it may be shared internally but not made available on the Internet. A stick given to contestants is outside that. Do not ship it |
| Java API documentation built from the OpenJDK source | [OpenJDK GPLv2 with Classpath Exception](https://openjdk.org/legal/gplv2+ce.html) | The OpenJDK source is GPLv2 with the Classpath Exception | **not shipped (decision 2026-12-08)** | The source licence is clear. Whether the generated javadoc pages (the comments are part of that source, but the pages carry an Oracle copyright footer and bundled third-party scripts) may be handed out under that licence is a legal reading that was not settled from the pages available. Until an owner decides, the stick carries no Java API reference |

Every package built for the stick carries a manifest line with the name, version, source URL, licence and the attribution
text above, so the stick's documentation index can show them. Do not add a package without a row in this table.

### Attribution page for the cppreference package

The package carries a page `ATTRIBUTION.html`, linked from the documentation index, that says:

- the content is from cppreference.com, with a link to https://en.cppreference.com;
- it is licensed under Creative Commons Attribution-ShareAlike 3.0 Unported (https://creativecommons.org/licenses/by-sa/3.0/),
  and also under the GNU Free Documentation License, with the **full licence texts kept inside the package** (the stick is offline,
  so a web link is not enough; **not built yet, required before the first production release**);
- which archive it is (name, date, where it was downloaded) and that we changed nothing in the pages, or what we did change;
- that a changed copy must stay under the same licence.

The notices already in the archive's pages stay as they are. The Python package carries the PSF licence text and its copyright
line in the same way, so the index links one attribution entry per package.

### Not shipped

On 2026-12-08 the owners decided that the library carries only the C and C++ reference and the Python documentation. Kotlin
documentation and Java API documentation built from the OpenJDK source are not shipped, so their licence questions (which licence
covers the published Kotlin text, and whether OpenJDK-built javadoc may be redistributed) are closed for now. Oracle's Java
documentation stays a **no**. Reopen a row only with a new decision and a new licence check.
