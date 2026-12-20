"""Who gets the identity token and the checkout credentials. Read as text, like test_image_profiles."""

import re
import unittest
from pathlib import Path

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"


def job(text, name):
    """The lines of one top-level job of a workflow file."""
    match = re.search(rf"^  {re.escape(name)}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", text, re.M | re.S)
    assert match, f"no job {name}"
    return match.group(1)


class WorkflowPermissionTests(unittest.TestCase):
    def setUp(self):
        self.image = (WORKFLOWS / "keeper-image.yml").read_text(encoding="utf-8")

    def test_the_agent_build_does_not_get_an_identity_token(self):
        top = self.image.split("\njobs:", 1)[0]
        self.assertNotIn("id-token", top, "the workflow-level permissions give every job a token")
        self.assertNotIn("id-token", job(self.image, "build-agent"))
        image = job(self.image, "image")
        self.assertIn("id-token: write", image)
        self.assertIn("contents: read", image)

    def test_docs_build_attestation_and_azure_publication_use_separate_jobs(self):
        build = job(self.image, "build-docs")
        attest = job(self.image, "attest-docs")
        # The image job publishes the docs: a second job in the environment would ask for a second approval.
        publish = job(self.image, "image")
        # The build runs pip and upstream code, so it holds no token; its packages must be hash locked.
        self.assertNotIn("id-token", build)
        self.assertNotIn("attestations", build)
        self.assertIn("--require-hashes", build)
        self.assertNotIn("environment:", build)
        self.assertNotIn("azure/login", build)
        self.assertIn("needs: build-docs", attest)
        self.assertIn("attestations: write", attest)
        self.assertNotIn("run:", attest)
        self.assertNotIn("azure/login", attest)
        self.assertIn("needs: [build-agent, build-docs, attest-docs]", publish)
        self.assertIn("attest-docs.result == 'success'", publish)
        self.assertEqual(len(re.findall(r"^    environment:", self.image, re.M)), 1, "one approval per release")
        self.assertIn("environment:", publish)
        self.assertIn("CK_IMAGE_PUBLISH_ENABLED", publish)
        self.assertIn("azure/login", publish)
        self.assertIn("--docs --account", publish)
        self.assertNotIn("attestations: write", publish)

    def test_the_release_files_job_does_not_keep_the_checkout_token(self):
        release = (WORKFLOWS / "release.yml").read_text(encoding="utf-8")
        files = job(release, "files")
        self.assertIn("persist-credentials: false", files)


if __name__ == "__main__":
    unittest.main()
