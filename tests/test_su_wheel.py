"""build-image limits su to the sudo group with pam_wheel. The edit itself runs in a chroot, so this checks the sed
expression on the stock su stacks and that the rule is `requisite`: a rejected caller must stop before the password
prompt, which `required` would still show."""

import re
import shutil
import subprocess
import unittest
from pathlib import Path

BUILD = (Path(__file__).resolve().parents[1] / "tools/build-image").read_text(encoding="utf-8")
SED = shutil.which("sed")
STOCK = ["# auth       required   pam_wheel.so\n", "#auth required pam_wheel.so\n"]


def expression():
    match = re.search(r"^sed -i -E '(s/\^#.*pam_wheel.*)' \"\$MNT/etc/pam.d/su\"$", BUILD, re.M)
    assert match, "the pam_wheel edit is gone from build-image"
    return match.group(1)


@unittest.skipUnless(SED, "no sed on this machine: the su rule test is skipped")
class SuWheelTests(unittest.TestCase):
    def edit(self, line):
        return subprocess.run([SED, "-E", expression()], input=line, capture_output=True, text=True,
                              check=True).stdout

    def test_the_stock_commented_line_becomes_a_requisite_wheel_rule(self):
        for line in STOCK:
            self.assertEqual(self.edit(line), "auth requisite pam_wheel.so use_uid group=sudo\n")

    def test_other_lines_are_left_alone(self):
        for line in ["auth sufficient pam_rootok.so\n", "@include common-auth\n"]:
            self.assertEqual(self.edit(line), line)


if __name__ == "__main__":
    unittest.main()
