import os
from pathlib import Path
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock


BASE = Path(__file__).resolve().parents[1]


class DebianImageProfileTests(unittest.TestCase):
    def shell(self, script, env=None):
        return subprocess.run(
            ["bash", "-c", script],
            cwd=BASE,
            env=os.environ | (env or {}),
            text=True,
            capture_output=True,
            check=True,
        ).stdout

    def test_debian_profile_selects_the_debian_archives_and_packages(self):
        output = self.shell(
            'source image/profiles/debian/profile.sh; configure_debian_profile; '
            'printf "%s\\n" "$SUITE" "$KERNEL_PACKAGES" "$DESKTOP_PACKAGES" "${APT_SOURCES[@]}"'
        )
        suite, kernel, desktop, *sources = output.splitlines()
        self.assertEqual(suite, "trixie")
        self.assertEqual(kernel.split(",")[0], "linux-image-amd64")
        # Without these the desktop or Wi-Fi does not start on common hardware, and a VM boot test cannot show it.
        for firmware in ("amd-graphics", "intel-graphics", "nvidia-graphics", "iwlwifi", "realtek"):
            self.assertIn("firmware-" + firmware, kernel.split(","))
        self.assertIn("lightdm", desktop.split(","))
        for package in ("fluxbox", "tint2", "idesk", "dunst", "dex", "x11-utils"):
            self.assertIn(package, desktop.split(","))
        self.assertFalse([p for p in desktop.split(",") if p.startswith("xfce4")])
        self.assertNotIn("xubuntu-core", desktop.split(","))
        self.assertEqual(len(sources), 3)
        self.assertIn("/archive/debian/", sources[0])
        for source in sources:
            self.assertTrue(source.endswith(" main non-free-firmware"), source)
        self.assertIn("trixie-updates main", sources[1])
        self.assertIn("/archive/debian-security/", sources[2])
        self.assertIn("trixie-security main", sources[2])

    def test_debian_uses_chromium(self):
        output = self.shell(
            'source image/profiles/debian/profile.sh; configure_debian_profile; printf "%s\\n" "$BROWSER" "$BROWSER_PACKAGES"'
        )
        self.assertEqual(output.splitlines(), ["chromium", "chromium"])

    def test_finish_debian_chromium_points_every_launcher_at_chromium(self):
        with tempfile.TemporaryDirectory() as root:
            output = self.shell(f'''
                source image/profiles/debian/profile.sh
                root={root}
                mkdir -p "$root/usr/lib/firefox/distribution" "$root/etc/skel/Desktop" "$root/usr/share/applications" \
                  "$root/usr/local/bin" "$root/etc/xdg/xdg-xubuntu/menus" "$root/etc/xdg/xdg-xubuntu/xfce4/whiskermenu"
                touch "$root/etc/skel/Desktop/firefox.desktop"
                echo "<Filename>firefox.desktop</Filename>" >"$root/etc/xdg/xdg-xubuntu/menus/xfce-applications.menu"
                echo WebBrowser=firefox >"$root/etc/xdg/xdg-xubuntu/xfce4/helpers.rc"
                echo favorites=firefox.desktop >"$root/etc/xdg/xdg-xubuntu/xfce4/whiskermenu/defaults.rc"
                echo Exec=firefox >"$root/usr/share/applications/ck-documentation.desktop"
                cp "$root/usr/share/applications/ck-documentation.desktop" "$root/etc/skel/Desktop/"
                echo 'required="/usr/lib/firefox /usr/share/codium"' >"$root/usr/local/bin/ck-warm-up"
                finish_debian_chromium "$root"
                grep -rl firefox "$root" || echo none
                test ! -e "$root/usr/lib/firefox" && echo gone
            ''')
        self.assertEqual(output.split(), ["none", "gone"])

    def test_xauth_lookup_filters_to_root_x_servers(self):
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            root_auth = base / "root-xorg.auth"
            nonroot_auth = base / "nonroot-xorg.auth"
            unrelated_auth = base / "unrelated-root.auth"
            for path in (root_auth, nonroot_auth, unrelated_auth):
                path.write_text("cookie")

            ps_stub = base / "ps"
            ps_stub.write_text(
                "#!/bin/sh\n"
                "case \" $* \" in\n"
                f"  *' -U '*|*' -u '*) echo \"0 0 /usr/sbin/unrelated -auth {unrelated_auth}\" ;;\n"
                f"  *' -C Xorg,X '*) ;;\n"
                f"  *) echo \"0 0 /usr/sbin/unrelated -auth {unrelated_auth}\" ;;\n"
                "esac\n"
                f"echo \"1000 1000 /usr/bin/Xorg :1 -auth {nonroot_auth}\"\n"
                f"echo \"1000 0 /usr/bin/Xorg :2 -auth {nonroot_auth}\"\n"
                f"echo \"0 1000 /usr/bin/Xorg :3 -auth {nonroot_auth}\"\n"
                f"echo \"0 0 /usr/lib/xorg/Xorg :0 -auth {root_auth}\"\n",
                encoding="utf-8",
            )
            ps_stub.chmod(0o755)
            ffmpeg_stub = base / "ffmpeg"
            ffmpeg_stub.write_text("#!/bin/sh\nprintf '%s\\n' \"$XAUTHORITY\"\n", encoding="utf-8")
            ffmpeg_stub.chmod(0o755)

            env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}")
            shot = subprocess.run(
                ["bash", str(BASE / "image/patch/rootfs/usr/local/bin/ck-screenshot")],
                env=env, capture_output=True, text=True, check=True,
            )
            self.assertEqual(shot.stdout.strip(), str(root_auth))

            recorder_text = (BASE / "image/patch/rootfs/usr/local/bin/ck-recorder").read_text(encoding="utf-8")
            start = recorder_text.index("find_xauth()")
            end = recorder_text.index("\n}\n", start) + 3
            rec = subprocess.run(
                ["bash", "-c", f"DISPLAY_NAME=:0\n{recorder_text[start:end]}\nfind_xauth\nprintf '%s\\n' \"$XAUTHORITY\""],
                env=env, capture_output=True, text=True, check=True,
            )
            self.assertEqual(rec.stdout.strip(), str(root_auth))

    def test_every_image_gets_what_wifi_needs(self):
        # network-manager only recommends these, no image installs recommends, and a VM boot test has no Wi-Fi.
        build = (BASE / "tools" / "build-image").read_text(encoding="utf-8")
        include = next(line for line in build.splitlines() if line.lstrip().startswith("--include=apt,"))
        for package in ("network-manager", "wpasupplicant", "wireless-regdb", "polkitd"):
            self.assertIn(package, include.split("--include=")[1].split(","))

    def test_the_image_shows_no_text_login_on_tty1(self):
        # tty1 showed "<team> login:" on the boot screen for the seconds before LightDM starts.
        build = (BASE / "tools" / "build-image").read_text(encoding="utf-8")
        self.assertIn('\nchroot "$MNT" systemctl mask getty@tty1.service\n', build)

    def test_the_build_wants_polkitd_installed_not_only_known(self):
        build = (BASE / "tools" / "build-image").read_text(encoding="utf-8")
        start = build.index('[[ $(chroot "$MNT" dpkg-query')
        guard = build[start:build.index("\n}\n", start) + 3]
        # A removed package that left its settings answers "config-files" with success; a missing one fails.
        for answer, accepted in (("printf installed", True), ("printf config-files", False), ("return 1", False)):
            script = "chroot() { %s; }\n%secho passed" % (answer, guard)
            run = subprocess.run(["bash", "-c", script], text=True, capture_output=True)
            self.assertEqual(run.stdout.strip() == "passed", accepted, answer)

    def test_debian_source_overrides_keep_security_separate(self):
        output = self.shell(
            'source image/profiles/debian/profile.sh; configure_debian_profile; '
            'printf "%s\\n" "${APT_SOURCES[@]}"',
            {
                "CK_MIRROR": "https://base.test/debian",
                "CK_SECURITY_MIRROR": "https://security.test/debian-security",
            },
        )
        self.assertEqual(
            output.splitlines(),
            [
                "deb https://base.test/debian trixie main non-free-firmware",
                "deb https://base.test/debian trixie-updates main non-free-firmware",
                "deb https://security.test/debian-security trixie-security main non-free-firmware",
            ],
        )

    def test_debian_pam_insert_preserves_login_stacks(self):
        output = self.shell(r'''
            set -eu
            source image/profiles/debian/profile.sh
            fixture=$(mktemp -d)
            trap 'rm -rf "$fixture"' EXIT
            mkdir -p "$fixture/etc/pam.d"
            printf '%s\n' '#%PAM-1.0' 'auth requisite pam_nologin.so' '@include common-auth' >"$fixture/etc/pam.d/lightdm"
            cp "$fixture/etc/pam.d/lightdm" "$fixture/etc/pam.d/lightdm-autologin"
            configure_debian_lightdm "$fixture"
            cat "$fixture/etc/pam.d/lightdm" "$fixture/etc/pam.d/lightdm-autologin"
        ''')
        lines = output.splitlines()
        self.assertEqual(lines.count("auth sufficient pam_succeed_if.so user ingroup nopasswdlogin"), 1)
        reset_rule = lines.index("auth sufficient pam_succeed_if.so user ingroup nopasswdlogin")
        self.assertLess(lines.index("auth requisite pam_nologin.so"), reset_rule)
        self.assertGreater(lines.index("@include common-auth"), reset_rule)

    def test_build_downloads_retry_and_time_out(self):
        text = (BASE / "tools/build-image").read_text()
        for opt in ('Acquire::Retries "8"', 'Acquire::http::Timeout "60"', 'Acquire::https::Timeout "60"'):
            self.assertIn(opt, text)

    def test_watchdog_reaches_pkill_when_a_diagnostic_fails(self):
        text = (BASE / ".github/workflows/image-profiles.yml").read_text()
        watchdog = text[text.index("sleep 1500"):text.index("sudo pkill -f tools/build-image")]
        self.assertIn("set +e", text[text.index("sleep 1500") - 200:text.index("sleep 1500")])
        self.assertNotIn("set -e", watchdog)

    def test_watchdog_cleans_up_sleep_timer_on_early_exit(self):
        text = (BASE / ".github/workflows/image-profiles.yml").read_text()
        start = text.index("set +e # the step runs with errexit")
        end = text.index("args=()", start)
        snippet = text[start:end].replace("sleep 1500", "sleep 60")
        # Run the extracted watchdog snippet in a bounded subshell that exits early (both success and failure).
        script = (
            "set -euo pipefail\n"
            f"(\n  {snippet.splitlines()[0]}\n"
            + "\n".join(snippet.splitlines()[1:4])
            + "\n  wait \"$sleep_pid\" || exit 0\n) &\nwatchdog=$!\n"
            "trap 'kill \"$watchdog\" 2>/dev/null || true' EXIT\n"
            "sleep 0.1\n"
            "kill \"$watchdog\" 2>/dev/null || true\n"
            "wait \"$watchdog\" 2>/dev/null || true\n"
        )
        run = subprocess.run(["bash", "-c", script], text=True, capture_output=True, timeout=5)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("trap 'kill \"$sleep_pid\"", snippet)
        self.assertIn("trap 'kill \"$watchdog\"", snippet)


    def test_usb_tethering_drivers_are_blocked_in_modprobe(self):
        lines = {
            line.strip()
            for line in (BASE / "image/keeper/rootfs/etc/modprobe.d/ck-blocked.conf")
            .read_text(encoding="utf-8")
            .splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        }
        for mod in ("thunderbolt", "rndis_host", "cdc_ether", "cdc_ncm", "cdc_eem", "cdc_subset", "ipheth", "zaurus"):
            self.assertIn(f"install {mod} /bin/false", lines, mod)
            self.assertIn(f"blacklist {mod}", lines, mod)


if __name__ == "__main__":
    unittest.main()
