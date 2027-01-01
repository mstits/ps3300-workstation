"""Offline Installer response fixtures. Never pass a test package to Installer."""
import hashlib
import importlib.util
from pathlib import Path
import plistlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "check_installer_choices.py"
spec = importlib.util.spec_from_file_location("installer_choices", script)
choices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(choices)


def tree(pkg):
    def part(name):
        return dict(choiceIdentifier=name, childItems=[], choiceIsVisible=True,
                    choiceIsEnabled=name == "driver", choiceIsSelected=int(name == "app"),
                    choiceSizeInKilobytes=123, pathsOfActivePackagesInChoice=[pkg.as_uri() + "#" + name + ".pkg"])
    return [dict(childItems=[part("app"), part("driver")], choiceIsVisible=True,
                 choiceIsEnabled=True, pathsOfActivePackagesInChoice=[])]


def settings(call):
    return [dict(choiceIdentifier=name, choiceAttribute=attr, attributeSetting=value)
            for name, attrs in (("app", (True, False, 1)), ("driver", (True, True, call)))
            for attr, value in zip(("visible", "enabled", "selected"), attrs)]


class InstallerChoices(unittest.TestCase):
    def test_default_rejects_hidden_unlocked_skipped_or_wrong_payload(self):
        pkg = Path.cwd() / "folder with spaces" / "example.pkg"
        choices.defaults(tree(pkg), pkg)
        for index, changes in [
                (0, dict(choiceIsEnabled=True)), (0, dict(choiceIsSelected=0)),
                (1, dict(choiceIsSelected=1)), (1, dict(choiceIsEnabled=False)),
                (1, dict(choiceIsVisible=False)), (0, dict(choiceSizeInKilobytes=0)),
                (0, dict(pathsOfActivePackagesInChoice=[])),
                (0, dict(pathsOfActivePackagesInChoice=[pkg.as_uri() + "#driver.pkg"])),
                (1, dict(pathsOfActivePackagesInChoice=[pkg.with_name("other.pkg").as_uri() + "#driver.pkg"])),
                (0, dict(childItems=[{}])), (1, dict(choiceIdentifier="app"))]:
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                rows = tree(pkg)
                rows[0]["childItems"][index].update(changes)
                choices.defaults(rows, pkg)

    def test_toggle_requires_exactly_the_two_complete_visible_choices(self):
        choices.selections(settings(1)[::-1], 1, "on")
        for rows in (settings(0), settings(1)[:-1], settings(1) + settings(1)[:1],
                     settings(1) + [{}], [], None):
            with self.assertRaises(ValueError):
                choices.selections(rows, 1, "on")
        for i, wrong in enumerate((False, True, 0, False, False, 0)):
            with self.subTest(i=i), self.assertRaises(ValueError):
                rows = settings(1)
                rows[i]["attributeSetting"] = wrong
                choices.selections(rows, 1, "on")
        with self.assertRaises(ValueError):
            choices.selections(settings(1), 0, "undo")

    def test_refuses_root_before_invoking_installer(self):
        with patch.object(choices.sys, "platform", "darwin"), \
                patch.object(choices.os, "geteuid", return_value=0, create=True), \
                patch.object(choices.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "without sudo"):
                choices.inspect(Path("PS-3300-0.1.0-12.pkg"), "0"*64)
            run.assert_not_called()

    def test_only_queries_checked_bytes_and_driver_edits(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(choices.sys, "platform", "darwin"), \
                patch.object(choices.os, "geteuid", return_value=501, create=True), \
                patch.object(choices.subprocess, "run") as run:
            source = Path(tmp) / "PS-3300-0.1.0-12-candidate.pkg"
            source.write_bytes(b"fixture")
            digest = hashlib.sha256(b"fixture").hexdigest()
            with self.assertRaises(ValueError):
                choices.inspect(source, "0"*64)
            run.assert_not_called()
            edits = []

            def query(command, **kw):
                pkg = Path(command[-3])
                self.assertEqual(command[0], "/usr/sbin/installer")
                self.assertEqual(command[-4:], ["-pkg", str(pkg), "-target", "/"])
                self.assertNotEqual(pkg, source)
                self.assertEqual(pkg.read_bytes(), b"fixture")
                self.assertEqual(kw["env"]["TMPDIR"], str(pkg.parent))
                self.assertTrue(kw["check"])
                if not edits:
                    self.assertEqual(command[1:-4], ["-showChoicesXML"])
                    edits.append(None)
                    source.write_bytes(b"replacement")
                    rows = tree(pkg)
                else:
                    self.assertEqual(command[1:-4], ["-showChoicesAfterApplyingChangesXML",
                                                     str(pkg.parent / "changes.plist")])
                    request = plistlib.loads(Path(command[2]).read_bytes())
                    edits.append([item["attributeSetting"] for item in request])
                    for item in request:
                        self.assertEqual((item["choiceIdentifier"], item["choiceAttribute"]), ("driver", "selected"))
                    rows = settings(edits[-1][-1] if request else 0)
                return subprocess.CompletedProcess(command, 0, stdout=plistlib.dumps(rows))

            run.side_effect = query
            choices.inspect(source, digest)
            self.assertEqual(edits, [None, [], [0], [1], [1, 0]])
            self.assertFalse(run.call_args.kwargs["cwd"].exists())
