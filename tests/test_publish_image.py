"""Check the Keeper OS publisher without contacting Azure."""

import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest


PUBLISH = Path(__file__).resolve().parents[1] / "tools" / "publish-image"
INDEX = "images/images.json"
NAME = "keeper-os-1.2.3.img.zst"
FAKE_AZ = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
assert args[:2] == ["storage", "blob"]
action = args[2]

def flag(name):
    return args[args.index(name) + 1]

assert flag("--container-name") == "downloads"
assert flag("--auth-mode") == "login"
name = flag("--name")
state_path = Path(os.environ["CK_TEST_STATE"])
state = json.loads(state_path.read_text())
state["calls"].append([action, name, args])
blobs = state["blobs"]
blob = blobs.get(name)

if action == "exists":
    print(json.dumps(blob is not None))
elif action == "show":
    value = blob
    for key in flag("--query").split("."):
        value = value[key]
    print(value)
elif action == "download":
    assert flag("--if-match") == blob["properties"]["etag"]
    Path(flag("--file")).write_bytes(bytes.fromhex(blob["data"]))
elif action == "upload":
    state_path.write_text(json.dumps(state))
    if name == os.environ.get("CK_TEST_FAIL_BLOB"):
        sys.exit("simulated upload failure")
    # Another writer replaces the index just before this upload: once, or on every attempt.
    if name == os.environ.get("CK_TEST_CHANGE_ETAG") and (
            not state.get("changed") or os.environ.get("CK_TEST_CHANGE_ETAG_EVERY")):
        state["changed"] = True
        blob["properties"]["etag"] = "concurrent-etag-" + str(len(state["calls"]))
        state_path.write_text(json.dumps(state))
    if "--if-none-match" in args:
        assert flag("--if-none-match") == "*" and blob is None
    if "--if-match" in args:
        assert flag("--if-match") == blob["properties"]["etag"]
    metadata = {}
    if "--metadata" in args:
        key, value = flag("--metadata").split("=", 1)
        metadata[key] = value
    blobs[name] = {
        "data": Path(flag("--file")).read_bytes().hex(),
        "metadata": metadata,
        "properties": {"etag": "etag-" + str(len(state["calls"]))},
    }
elif action == "delete":
    del blobs[name]
else:
    sys.exit(f"unexpected Azure command: {action}")
state_path.write_text(json.dumps(state))
'''


class ImagePublishTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="ck-publish-test-")
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.files = self.directory / "files"
        self.files.mkdir()
        compressed = b"compressed image fixture"
        (self.files / NAME).write_bytes(compressed)
        self.sha = hashlib.sha256(compressed).hexdigest()
        self.size = len(compressed)
        (self.files / f"{NAME}.sha256").write_text(f"{self.sha}  {NAME}\n")
        (self.files / "keeper-os-1.2.3.packages.txt").write_text("package 1\n")
        (self.files / "SOURCE-OFFER.txt").write_text("The written offer\n")
        (self.files / "keeper-os-1.2.3.THIRD-PARTY-LICENSES.txt").write_text("The notices\n")
        self.write_build_info()
        self.state = self.directory / "storage.json"
        self.state.write_text(json.dumps({"calls": [], "blobs": {}}))
        azure = self.directory / "az"
        azure.write_text(FAKE_AZ)
        azure.chmod(0o755)

    def write_build_info(self, profile="debian", debug_login="0", serial_console="0", config_public_keys="supplied"):
        (self.files / "keeper-os-1.2.3.build.txt").write_text(
            f"profile={profile}\ndebug_login={debug_login}\nserial_console={serial_console}\n"
            f"config_public_keys={config_public_keys}\n")

    def run_publish(self, *args, **env):
        return subprocess.run(
            [sys.executable, PUBLISH, self.files, "1.2.3", *args],
            env=dict(os.environ, PATH=f"{self.directory}:{os.environ['PATH']}",
                     CK_TEST_STATE=str(self.state), CK_PUBLISH_RETRY_SECONDS="0", **env),
            text=True, capture_output=True,
        )

    def storage(self):
        return json.loads(self.state.read_text())

    def run_docs_publish(self):
        return subprocess.run(
            [sys.executable, PUBLISH, self.files, "--docs", "--account", "cktest"],
            env=dict(os.environ, PATH=f"{self.directory}:{os.environ['PATH']}",
                     CK_TEST_STATE=str(self.state)),
            text=True, capture_output=True,
        )

    def test_docs_catalog_is_published_after_verified_immutable_archives(self):
        packages = []
        for language in ("cpp", "python3"):
            content = language.encode()
            digest = hashlib.sha256(content).hexdigest()
            package_id = f"{language}-1-{digest[:16]}"
            name = f"{package_id}.tar.zst"
            (self.files / name).write_bytes(content)
            packages.append({"id": package_id, "filename": name, "blob": f"docs/{name}",
                             "size": len(content), "sha256": digest})
        manifest = self.files / "docs.json"
        manifest.write_text(json.dumps({"packages": packages}))

        last = self.files / packages[-1]["filename"]
        last.write_bytes(b"corrupt")
        refused = self.run_docs_publish()
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("size or SHA-256", refused.stderr)
        self.assertEqual(self.storage()["calls"], [])

        last.write_bytes(b"python3")
        published = self.run_docs_publish()
        self.assertEqual(published.returncode, 0, published.stderr)
        manifest_blob = "docs/docs.json"
        self.assertEqual(self.uploaded(), [package["blob"] for package in packages] + [manifest_blob])
        retry = self.run_docs_publish()
        self.assertEqual(retry.returncode, 0, retry.stderr)
        self.assertEqual(self.uploaded().count(packages[0]["blob"]), 1)

    def test_staging_uses_the_hub_manifest_contract(self):
        run = self.run_publish()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(json.loads(run.stdout), {"images": [{
            "id": "keeper-os-1.2.3", "name": "Keeper OS", "version": "1.2.3",
            "filename": NAME, "blob": f"images/{NAME}", "size": self.size, "sha256": self.sha,
            "family": "debian", "profile": "generic",
            "source_offer": "images/keeper-os-1.2.3.SOURCE-OFFER.txt",
        }]})
        self.assertEqual(self.storage()["calls"], [])

    def test_publish_keeps_the_existing_index_and_puts_the_new_index_last(self):
        old_image = {"id": "keeper-os-1.2.2", "version": "1.2.2"}
        self.state.write_text(json.dumps({"calls": [], "blobs": {INDEX: {
            "data": json.dumps({"images": [old_image]}).encode().hex(),
            "properties": {"etag": "previous-etag"},
        }}}))
        run = self.run_publish("--account", "cktest")
        self.assertEqual(run.returncode, 0, run.stderr)
        state = self.storage()
        uploads = [(name, args) for action, name, args in state["calls"] if action == "upload"]
        self.assertEqual([name for name, _ in uploads], [
            f"images/{NAME}", f"images/{NAME}.sha256",
            "images/keeper-os-1.2.3.packages.txt", "images/keeper-os-1.2.3.SOURCE-OFFER.txt",
            "images/keeper-os-1.2.3.THIRD-PARTY-LICENSES.txt", INDEX,
        ])
        self.assertIn("previous-etag", uploads[-1][1])
        images = json.loads(bytes.fromhex(state["blobs"][INDEX]["data"]))["images"]
        self.assertEqual(images[0], old_image)
        self.assertEqual(images[1]["sha256"], self.sha)
        self.assertIn(f'attachment; filename="{NAME}"', uploads[0][1])

    def protect(self, der=b"public certificate"):
        (self.files / "keeper-os-1.2.3.build.txt").write_text(
            "profile=debian\ndebug_login=0\nserial_console=0\nconfig_public_keys=supplied\nsigned_uki=1\n")
        if der is not None:
            (self.files / "keeper-os-1.2.3.uki-cert.der").write_bytes(der)

    def uploaded(self):
        return [name for action, name, _ in self.storage()["calls"] if action == "upload"]

    def test_a_signed_image_publishes_its_public_certificate(self):
        self.protect()
        run = self.run_publish("--account", "cktest")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("images/keeper-os-1.2.3.uki-cert.der", self.uploaded())
        self.assertNotIn("key", " ".join(n for n in self.uploaded() if n.endswith(".der")))

    def test_an_unsigned_image_publishes_no_certificate(self):
        run = self.run_publish("--account", "cktest")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertFalse([n for n in self.uploaded() if n.endswith(".der")])

    def test_a_signed_image_without_its_certificate_is_refused(self):
        self.protect(der=None)
        run = self.run_publish("--account", "cktest")
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("uki-cert.der", run.stderr)
        self.assertEqual(self.storage()["calls"], [])

    def test_a_certificate_beside_an_unsigned_image_is_refused(self):
        (self.files / "keeper-os-1.2.3.uki-cert.der").write_bytes(b"x")
        run = self.run_publish("--account", "cktest")
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(self.storage()["calls"], [])

    def test_only_the_newest_two_images_of_each_family_stay(self):
        def listed(family, version):
            image_id = f"keeper-os-{version}"
            return {"id": image_id, "version": version, "family": family, "filename": f"{image_id}.img.zst",
                    "blob": f"images/{image_id}.img.zst", "source_offer": f"images/{image_id}.SOURCE-OFFER.txt"}

        old = [listed("debian", "1.2.0"), listed("ubuntu", "1.2.0-ubuntu"), listed("debian", "1.2.1"),
               listed("debian", "1.2.2")]
        blobs = {INDEX: {"data": json.dumps({"images": old}).encode().hex(), "properties": {"etag": "e"}}}
        for image in old:
            for name in (image["blob"], f"images/{image['filename']}.sha256", f"images/{image['id']}.packages.txt",
                         image["source_offer"]):
                blobs[name] = {"data": "", "metadata": {}, "properties": {"etag": "x"}}
        self.state.write_text(json.dumps({"calls": [], "blobs": blobs}))
        run = self.run_publish("--account", "cktest")
        self.assertEqual(run.returncode, 0, run.stderr)
        state = self.storage()
        index = json.loads(bytes.fromhex(state["blobs"][INDEX]["data"]))
        self.assertEqual([image["id"] for image in index["images"]],
                         ["keeper-os-1.2.0-ubuntu", "keeper-os-1.2.2", "keeper-os-1.2.3"])
        self.assertNotIn("images/keeper-os-1.2.0.img.zst", state["blobs"])
        self.assertNotIn("images/keeper-os-1.2.1.SOURCE-OFFER.txt", state["blobs"])
        self.assertIn("images/keeper-os-1.2.2.img.zst", state["blobs"])
        self.assertIn("images/keeper-os-1.2.0-ubuntu.img.zst", state["blobs"])
        actions = [(action, name) for action, name, _ in state["calls"] if action in ("upload", "delete")]
        self.assertLess(actions.index(("upload", INDEX)), actions.index(("delete", "images/keeper-os-1.2.0.img.zst")))

    def test_a_release_with_the_develop_hubs_key_is_refused(self):
        self.write_build_info(config_public_keys="develop")
        run = self.run_publish("--account", "cktest")
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("'develop'", run.stderr)
        self.assertEqual(self.storage()["calls"], [])

    def test_a_development_version_may_carry_the_develop_hubs_key(self):
        module = runpy.run_path(str(PUBLISH))
        info = {"debug_login": "0", "serial_console": "0", "config_public_keys": "develop"}
        module["refuse_test_build"](info, "1.2.3-dev.4.1-debian")
        with self.assertRaises(ValueError):
            module["refuse_test_build"](info, "1.2.3-debian")

    def test_only_the_newest_dev_image_of_each_family_stays(self):
        module = runpy.run_path(str(PUBLISH))
        images = [
            {"id": "keeper-os-1.2.0-dev.1", "family": "ubuntu"},
            {"id": "keeper-os-1.2.0-dev.1-debian", "family": "debian"},
            {"id": "keeper-os-1.2.0-dev.2", "family": "ubuntu"},
        ]
        kept, removed = module["prune"](images, keep=module["KEEP_PER_FAMILY_DEV"])
        self.assertEqual([image["id"] for image in kept], ["keeper-os-1.2.0-dev.1-debian", "keeper-os-1.2.0-dev.2"])
        self.assertEqual([image["id"] for image in removed], ["keeper-os-1.2.0-dev.1"])

    def test_an_image_without_the_agents_licence_notices_is_refused(self):
        (self.files / "keeper-os-1.2.3.THIRD-PARTY-LICENSES.txt").unlink()
        run = self.run_publish("--account", "cktest")
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("THIRD-PARTY-LICENSES", run.stderr)
        self.assertEqual(self.storage()["calls"], [])

    def test_invalid_checksum_stops_before_contacting_storage(self):
        (self.files / NAME).write_bytes(b"a different archive")
        run = self.run_publish("--account", "cktest")
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("checksum", run.stderr)
        self.assertEqual(self.storage()["calls"], [])

    def stored_index(self):
        old_data = json.dumps({"images": [{"id": "keeper-os-1.2.2"}]}).encode().hex()
        self.state.write_text(json.dumps({"calls": [], "blobs": {INDEX: {
            "data": old_data, "properties": {"etag": "previous-etag"},
        }}}))
        return old_data

    def test_a_rebuild_of_a_published_release_leaves_it_as_it_is(self):
        old_data = json.dumps({"images": [{"id": "keeper-os-1.2.3", "sha256": "an earlier build"}]}).encode().hex()
        self.state.write_text(json.dumps({"calls": [], "blobs": {INDEX: {
            "data": old_data, "properties": {"etag": "previous-etag"},
        }}}))
        run = self.run_publish("--account", "cktest")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("already published", run.stderr)
        state = self.storage()
        self.assertEqual([c for c in state["calls"] if c[0] in ("upload", "delete")], [])
        self.assertEqual(state["blobs"][INDEX]["data"], old_data)

    def test_a_stale_manifest_writer_cannot_replace_the_existing_index(self):
        old_data = self.stored_index()
        run = self.run_publish("--account", "cktest", CK_TEST_CHANGE_ETAG=INDEX, CK_TEST_CHANGE_ETAG_EVERY="1")
        self.assertNotEqual(run.returncode, 0)
        index = self.storage()["blobs"][INDEX]
        self.assertEqual(index["data"], old_data)
        self.assertTrue(index["properties"]["etag"].startswith("concurrent-etag"))

    def test_a_writer_that_lost_the_index_race_reads_it_again_and_publishes_on_top(self):
        self.stored_index()
        run = self.run_publish("--account", "cktest", CK_TEST_CHANGE_ETAG=INDEX)
        self.assertEqual(run.returncode, 0, run.stderr)
        ids = [image["id"] for image in json.loads(bytes.fromhex(self.storage()["blobs"][INDEX]["data"]))["images"]]
        self.assertEqual(ids, ["keeper-os-1.2.2", "keeper-os-1.2.3"])
        self.assertEqual(sum(c[:2] == ["upload", f"images/{NAME}"] for c in self.storage()["calls"]), 1)

    def test_retry_after_interrupted_upload_publishes_only_a_complete_release(self):
        failed = self.run_publish("--account", "cktest",
                                  CK_TEST_FAIL_BLOB="images/keeper-os-1.2.3.SOURCE-OFFER.txt")
        self.assertNotEqual(failed.returncode, 0)
        self.assertNotIn(INDEX, self.storage()["blobs"])
        retry = self.run_publish("--account", "cktest")
        self.assertEqual(retry.returncode, 0, retry.stderr)
        state = self.storage()
        self.assertIn(INDEX, state["blobs"])
        self.assertEqual(sum(c[:2] == ["upload", f"images/{NAME}"] for c in state["calls"]), 1)

    def test_the_family_comes_from_the_profile_the_image_was_built_with(self):
        self.write_build_info(profile="debian")
        run = self.run_publish()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(json.loads(run.stdout)["images"][0]["family"], "debian")
        # The light image is its own family, so retention keeps its releases apart from Debian's.
        self.write_build_info(profile="debian-light")
        self.assertEqual(json.loads(self.run_publish().stdout)["images"][0]["family"], "debian-light")
        self.assertIn("experimental", json.loads(self.run_publish().stdout)["images"][0]["name"])

    def test_a_release_publishes_only_the_debian_profile(self):
        for profile in ("ubuntu", "mint", "debian-light"):
            with self.subTest(profile):
                self.write_build_info(profile=profile)
                self.assertEqual(self.run_publish().returncode, 0)  # staging is not publishing
                run = self.run_publish("--account", "cktest")
                self.assertNotEqual(run.returncode, 0)
                self.assertIn("only publish the debian profile", run.stderr)
                self.assertEqual(self.storage()["calls"], [])
        module = runpy.run_path(str(PUBLISH))
        module["refuse_non_debian_release"]({"profile": "mint"}, "1.2.3-dev.4.1-mint")

    def test_a_test_build_is_staged_but_never_published(self):
        for field in ({"debug_login": "1"}, {"serial_console": "1"}, {"config_public_keys": "test"},
                      {"config_public_keys": "none"}):
            with self.subTest(field):
                self.write_build_info(**field)
                self.assertEqual(self.run_publish().returncode, 0)
                run = self.run_publish("--account", "cktest")
                self.assertNotEqual(run.returncode, 0)
                self.assertIn("test build", run.stderr)
                self.assertEqual(self.storage()["calls"], [])
