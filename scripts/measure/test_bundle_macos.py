"""Offline bundle checks with a fake CLI and signing tools in a temporary checkout."""
import hashlib
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parents[1]
LOCAL = "bundle_local_macos.sh"
DIRECT = "bundle_macos.sh"
LICENCES = ("LICENSE", "THIRD-PARTY-NOTICES")
CORPUS = ("paired_A.wav", "sing1.wav", "sing1b.wav", "sing2.wav", "README.md")


def executable(path, script):
    path.write_text("#!/bin/sh\n" + script + "\n")
    path.chmod(0o755)


class BundleMacOS(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="bundle test ")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()  # updater canonicalizes the macOS /var symlink
        tools = self.root / "scripts"
        tools.mkdir()
        for name in (DIRECT, LOCAL, "package_macos.sh", "promote_macos.py"):
            script = (SCRIPTS / name).read_text().replace("/usr/sbin/lsof", "lsof")
            (tools / name).write_text(script)
            (tools / name).chmod(0o755)
        for resource in ("presets/example.json", "reference/calibration/pot_law.json"):
            path = self.root / resource
            path.parent.mkdir(parents=True)
            path.write_text("{}")
        (tools / "factory-presets.sha256").write_text(f"{hashlib.sha256(b'{}').hexdigest()}  example.json\n")
        (tools / "bundle-assets.sha256").write_text(
            f"{hashlib.sha256(b'{}').hexdigest()}  pot_law.json\n"
            f"{hashlib.sha256(b'icon').hexdigest()}  PS-3300-Workstation.icns\n")
        for name in LICENCES:
            (self.root / name).write_text(name + " text")
        self.corpus = self.root / "corpus/voice"
        self.corpus.mkdir(parents=True)
        for name in CORPUS:
            (self.corpus / name).write_text(name)
        (tools / "voice-corpus.sha256").write_text("".join(
            f"{hashlib.sha256(name.encode()).hexdigest()}  {name}\n" for name in sorted(CORPUS)))
        executable(tools / "git", "exit 1")
        self.lsof()
        executable(tools / "plutil", "echo 7")
        executable(tools / "security", """echo '"Test Identity"'""")
        executable(tools / "codesign", """
if [ "$1" = "-d" ]; then echo 'designated => certificate leaf'; fi
if [ "$1" = "--force" ] && [ "$#" = 6 ]; then touch "$6.signed"; fi
""")
        self.cli = self.root / "ps3300"
        self.out = self.root / "output"
        self.old = self.out / "PS-3300.app"
        self.old.mkdir(parents=True)
        (self.old / "previous").write_text("intact")
        self.installed = self.old / "Contents/MacOS/ps3300"
        self.installed.parent.mkdir(parents=True)
        executable(self.installed, "exit 9")

    def lsof(self, target="", response=""):
        # The updater holds the inspected file open. Report its PID as a
        # positive control, optionally simulating another holder or a failure.
        executable(self.root / "scripts/lsof", f"""
for file do :; done
[ -x "$file" ] || exit 2
case "$file" in
    "$HOME/output/PS-3300.app/Contents/MacOS/PS-3300") copy=destination-launcher ;;
    "$HOME/output/PS-3300.app/Contents/MacOS/ps3300") copy=destination ;;
    "$HOME/output/.ps3300-previous."*/PS-3300.app/Contents/MacOS/ps3300) copy=moved ;;
    "$HOME/output/.ps3300-update."*/PS-3300.app/Contents/MacOS/PS-3300) copy=staged-launcher ;;
    "$HOME/output/.ps3300-update."*/PS-3300.app/Contents/MacOS/ps3300) copy=staged ;;
    *) exit 2 ;;
esac
if [ "$1" = -Fpf ]; then
    [ "$copy" = moved ] && [ "$#" = 4 ] && [ "$2" = +w ] &&
        [ "$3" = "${{file%/*}}/PS-3300" ] && [ -x "$3" ] || exit 2
    copy=moved-pair
fi
echo "$copy" >> "$HOME/checks"
if [ "$copy" = "{target}" ]; then
    {response or ':'}
fi
if [ "$copy" = moved-pair ]; then
    printf 'p%s\\nf9\\nf8\\n' "$PPID"
else
    echo "$PPID"
fi
""")

    def bundle(self, name, probe, *extra, release=False, **env):
        executable(self.cli, '[ "$*" = "--version" ] || exit 2\n' + probe)
        return subprocess.run(
            ["sh", self.root / "scripts" / name, *(["--release"] if release else []),
             self.cli, self.out, *extra],
            cwd=self.root, capture_output=True, text=True, umask=0o077,
            env={"HOME": str(self.root), "PATH": f"{self.root}/scripts:/bin:/usr/bin",
                 "TMPDIR": str(self.root),
                 "PS3300_SIGN_AS": "Test Identity" if name == LOCAL else "", **env},
        )

    def assert_rejected(self, result):
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn("--version", result.stderr)
        self.assert_old_untouched()

    def assert_old_untouched(self, *other_files):
        self.assertCountEqual(self.out.iterdir(), [self.old, *other_files])
        self.assertCountEqual(self.old.iterdir(), [self.old / "previous", self.old / "Contents"])
        self.assertEqual((self.old / "previous").read_text(), "intact")
        self.assertEqual(self.installed.read_text(), "#!/bin/sh\nexit 9\n")

    def test_failed_probe_with_valid_stdout(self):
        for name in (DIRECT, LOCAL):
            with self.subTest(name=name):
                self.assert_rejected(self.bundle(name, "echo 'ps3300 0.1.0'; exit 1"))

    def test_signed_copy_must_succeed_and_match(self):
        for probe in ("echo 'ps3300 0.1.0'; exit 1", "echo 'ps3300 0.1.1'"):
            with self.subTest(probe=probe):
                self.assert_rejected(self.bundle(LOCAL, f"""
if [ -f "$0.signed" ]; then {probe}; else echo 'ps3300 0.1.0'; fi
"""))

    def test_wrong_or_ambiguous_output(self):
        for output in ("", "other 0.1.0", "ps3300 invalid", "ps3300 0.1.0 extra",
                       "ps3300 0.1.0\nps3300 0.2.0"):
            with self.subTest(output=output):
                self.assert_rejected(self.bundle(DIRECT, f"echo '{output}'"))

    def test_unsigned_development_bundle(self):
        version = "0.1.0-dev.1+local.2"
        result = self.bundle(DIRECT, f"echo 'ps3300 {version}'")
        self.assertEqual(result.returncode, 0, result.stderr)
        plist = plistlib.loads((self.old / "Contents/Info.plist").read_bytes())
        self.assertEqual(plist["CFBundleShortVersionString"], version)
        self.assertEqual(plist["CFBundleVersion"], version)

    def test_local_launcher_runs_once_even_if_log_is_blocked(self):
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        launcher = self.installed.with_name("PS-3300")
        executable(self.installed, r"""
printf '%s\n' "$@" >> "$HOME/calls"
echo private-output
echo private-error >&2
exit 43
""")
        for case in ("normal", "rotate", "blocked", "read-only", "directory", "linked",
                     "hard-linked", "linked-parent", "linked-backup", "linked-home-slash",
                     "old-backup", "hard-linked-backup"):
            with self.subTest(case=case):
                home = self.root / case
                logs = home / "Library/Application Support/ps3300/logs"
                log = logs / "ps3300.log"
                outside = home / "other"
                outside.mkdir(parents=True)
                target = outside / "sentinel"
                target.write_text("unchanged")
                home_arg = str(home)
                backup = log.with_suffix(".log.1")
                if case == "linked-home-slash":
                    alias = self.root / "alias"
                    alias.symlink_to(home, target_is_directory=True)
                    home_arg = str(alias) + "//"
                elif case == "old-backup":
                    logs.mkdir(parents=True)
                    backup.write_text("prior run")
                    backup.chmod(0o644)
                elif case == "blocked":
                    (home / "Library").write_text("blocked")
                elif case == "read-only":
                    logs.mkdir(parents=True)
                    logs.chmod(0o500)
                elif case == "directory":
                    log.mkdir(parents=True)
                elif case == "linked":
                    logs.mkdir(parents=True)
                    log.symlink_to(target)
                elif case == "hard-linked":
                    logs.mkdir(parents=True)
                    log.hardlink_to(target)
                elif case == "linked-parent":
                    logs.parent.parent.mkdir(parents=True)
                    logs.parent.symlink_to(outside, target_is_directory=True)
                elif case in ("rotate", "linked-backup", "hard-linked-backup"):
                    logs.mkdir(parents=True)
                    with log.open("wb") as stream:
                        stream.truncate(10485761)
                    if case == "linked-backup":
                        backup.symlink_to(outside, target_is_directory=True)
                    elif case == "hard-linked-backup":
                        target.chmod(0o644)
                        backup.hardlink_to(target)
                result = subprocess.run(
                    [launcher, "-psn_123", "arg with spaces", "--kept"], cwd=home,
                    env={"HOME": home_arg, "PATH": "/bin:/usr/bin"},
                    capture_output=True, text=True, timeout=5, umask=0o022,
                )
                self.assertEqual(result.returncode, 43, result.stderr)
                self.assertEqual((home / "calls").read_text(), "arg with spaces\n--kept\n")
                self.assertNotIn("private-", result.stdout + result.stderr)
                self.assertEqual(list(outside.iterdir()), [target])
                self.assertEqual(target.read_text(), "unchanged")
                if case == "linked-home-slash":
                    self.assertFalse((home / "Library").exists())
                elif case == "hard-linked-backup":
                    self.assertTrue(backup.samefile(target))
                    self.assertEqual(target.stat().st_mode & 0o777, 0o644)
                elif case == "old-backup":
                    self.assertEqual(backup.read_text(), "prior run")
                    self.assertEqual(backup.stat().st_mode & 0o777, 0o600)
                elif case == "rotate":
                    self.assertEqual(backup.stat().st_size, 10485761)
                    self.assertEqual(backup.stat().st_mode & 0o777, 0o600)
                if case in ("normal", "rotate", "old-backup"):
                    self.assertEqual(log.stat().st_mode & 0o777, 0o600)
                    self.assertIn("private-output\nprivate-error\n", log.read_text())

    def test_first_local_build_checks_both_staged_executables(self):
        self.old.rename(self.root / "other copy")
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "checks").read_text().splitlines(), ["staged-launcher", "staged"])
        self.assertEqual(list(self.out.iterdir()), [self.old])
        self.assertEqual(self.installed.read_bytes(), self.cli.read_bytes())

    def test_local_update_keeps_old_build(self):
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "checks").read_text().splitlines(), ["staged-launcher", "staged", "destination", "moved"])
        plist = plistlib.loads((self.old / "Contents/Info.plist").read_bytes())
        self.assertEqual(plist["CFBundleShortVersionString"], "0.1.0")
        self.assertEqual(plist["CFBundleVersion"], "8")
        backups = list(self.out.glob(".ps3300-previous.*/PS-3300.app/previous"))
        self.assertEqual([p.read_text() for p in backups], ["intact"])
        self.assertFalse(list(self.out.glob(".ps3300-update.*")))

    def check_refusal(self, copy, response, message):
        self.lsof(copy, response)
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn(message, result.stderr)
        self.assert_old_untouched()

    def test_local_update_refuses_failed_destination_check(self):
        self.check_refusal("destination", "echo 'access denied' >&2; exit 1", "Could not check")

    def test_local_update_refuses_running_destination(self):
        self.check_refusal("destination", "echo 4242", "The destination app is running")

    def test_local_update_refuses_running_staged_copy(self):
        self.check_refusal("staged", "echo 4242", "The staged app is running")

    def test_local_update_refuses_busy_launcher_before_native_exec(self):
        launcher = self.installed.with_name("PS-3300")
        executable(launcher, "exit 10")
        for where in ("staged", "destination"):
            with self.subTest(where=where):
                self.check_refusal(where + "-launcher", "echo 4242", f"The {where} app is running")
                self.assertEqual(launcher.read_text(), "#!/bin/sh\nexit 10\n")

    def test_local_update_rechecks_old_files_after_moving_them(self):
        launcher = self.installed.with_name("PS-3300")
        executable(launcher, "exit 10")
        originals = (launcher.stat().st_ino, self.installed.stat().st_ino)
        for fault, reason in (
            ("echo p4242", "running"),
            ("exit 1", "Could not check"),
            ("echo warning >&2", "Could not check"),
            ('printf "p%s\\nf8\\n" "$PPID"; exit 0', "incomplete"),
            ('printf "p%s\\nf9\\nf9\\n" "$PPID"; exit 0', "incomplete"),
            ('kill -TERM "$PPID"', ""),
        ):
            with self.subTest(fault=fault):
                self.check_refusal("moved-pair", fault, reason)
                self.assertEqual((launcher.stat().st_ino, self.installed.stat().st_ino), originals)
        self.lsof()
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "checks").read_text().splitlines()[-5:], [
            "staged-launcher", "staged", "destination-launcher", "destination", "moved-pair",
        ])

    def test_local_update_rechecks_native_only_after_move(self):
        self.check_refusal("moved", "echo 4242", "running")
        self.check_refusal("moved", "exit 1", "Could not check")

    def test_local_update_does_not_nest_apps_if_destination_returns(self):
        self.lsof("moved", 'mkdir "$HOME/output/PS-3300.app"')
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn("destination reappeared", result.stderr)
        [saved] = self.out.glob(".ps3300-previous.*/PS-3300.app")
        self.assertIn(f"Previous version retained at {saved}", result.stderr)
        self.assertEqual((saved / "previous").read_text(), "intact")
        self.assertEqual(list(self.old.iterdir()), [])
        self.assertCountEqual(self.out.iterdir(), [saved.parent, self.old])

    def occupy_before_rename(self, action):
        # Insert the competitor after all shell checks, just before the
        # final rename. Never interfere with moving the old copy aside.
        executable(self.root / "scripts/python3", f"""
if [ "$2" = "$HOME/scripts/promote_macos.py" ]; then
    case "$5" in
        "$HOME/output/PS-3300.app"|"$HOME/output/"*.pkg) {action} || exit 99 ;;
    esac
fi
exec /usr/bin/python3 "$@"
""")

    def assert_preserved_backup(self, result):
        self.assertNotEqual(result.returncode, 0, result.stderr)
        [saved] = self.out.glob(".ps3300-previous.*/PS-3300.app")
        self.assertIn(f"Previous version retained at {saved}", result.stderr)
        self.assertEqual((saved / "previous").read_text(), "intact")
        self.assertCountEqual(self.out.iterdir(), [saved.parent, self.old])

    def test_local_update_does_not_follow_a_link_at_promotion(self):
        outside = self.root / "other"
        outside.mkdir()
        self.occupy_before_rename('ln -s "$HOME/other" "$5"')
        self.assert_preserved_backup(self.bundle(LOCAL, "echo 'ps3300 0.1.0'"))
        self.assertTrue(self.old.is_symlink())
        self.assertEqual(list(outside.iterdir()), [])

    def test_local_update_does_not_nest_backup_during_rollback(self):
        self.lsof("moved", "echo 4242")
        self.occupy_before_rename('mkdir "$5"')
        self.assert_preserved_backup(self.bundle(LOCAL, "echo 'ps3300 0.1.0'"))
        self.assertEqual(list(self.old.iterdir()), [])

    def test_installer_does_not_nest_package_in_late_directory(self):
        self.installer_tools()
        self.occupy_before_rename('mkdir "$5"')
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list((self.out / "PS-3300-7-201.pkg").iterdir()), [])
        self.assertFalse(list(self.out.glob(".ps3300-installer.*")))

    def test_local_update_restores_or_identifies_old_copy_on_promotion_failure(self):
        executable(self.root / "scripts/python3", """
case "$4" in
    "$HOME/output/.ps3300-update."*/PS-3300.app) exit 47 ;;
    "$HOME/output/.ps3300-previous."*/PS-3300.app) [ -z "$BREAK_ROLLBACK" ] || exit 48 ;;
esac
exec /usr/bin/python3 "$@"
""")
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 47, result.stderr)
        self.assert_old_untouched()
        result = self.bundle(LOCAL, "echo 'ps3300 0.1.0'", BREAK_ROLLBACK="yes")
        self.assertEqual(result.returncode, 47, result.stderr)
        [saved] = self.out.glob(".ps3300-previous.*/PS-3300.app")
        self.assertIn(f"Previous version retained at {saved}", result.stderr)
        self.assertEqual((saved / "previous").read_text(), "intact")
        self.assertEqual(list(self.out.iterdir()), [saved.parent])

    def test_local_update_refuses_linked_launcher(self):
        launcher = self.installed.with_name("PS-3300")
        launcher.symlink_to(self.installed)
        self.check_refusal("", "exit 0", "Could not check")
        self.assertTrue(launcher.is_symlink())

    def test_local_update_refuses_inconclusive_checks(self):
        for copy in ("staged", "destination"):
            for response in ("exit 1", "exit 127", 'echo "$PPID"; exit 2',
                             "exit 0", "echo 'incomplete scan' >&2"):
                with self.subTest(copy=copy, response=response):
                    self.check_refusal(copy, response, "Could not check")

    def test_source_identity_comes_from_the_binary(self):
        revision = "a1b2" * 10
        for name, dirty in [(DIRECT, False), (LOCAL, True)]:
            with self.subTest(name=name):
                source = f"0.1.0+g{revision}" + (".dirty.12345" if dirty else "")
                result = self.bundle(name, f"echo 'ps3300 {source}'")
                self.assertEqual(result.returncode, 0, result.stderr)
                plist = plistlib.loads((self.old / "Contents/Info.plist").read_bytes())
                self.assertEqual(plist["PS3300SourceVersion"], source)
                self.assertEqual(plist["PS3300Commit"], revision)
                self.assertIs(plist["PS3300Dirty"], dirty)
                self.assertEqual(plist["CFBundleShortVersionString"], "0.1.0")
                self.assertEqual(plist["CFBundleVersion"], "8" if name == LOCAL else "0.1.0")

    def test_readable_bundle_even_when_built_privately(self):
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        for path in [self.old, *self.old.rglob("*")]:
            execute = path.is_dir() or path.parent.name == "MacOS"
            self.assertEqual(path.stat().st_mode & 0o777, 0o755 if execute else 0o644, path)

    def test_bundle_matches_the_factory_set_defined_in_code(self):
        # Check the shipped list against the factory names, without reading
        # arbitrary personal files that might sit beside the exported set.
        factory = (SCRIPTS.parent / "crates/ps3300-core/src/factory.rs").read_text()
        names = set(re.findall(r'"([0-9]+_[A-Za-z0-9_.-]+\.json)"', factory))
        self.assertTrue(names)
        manifest = (SCRIPTS / "factory-presets.sha256").read_bytes()
        (self.root / "scripts/factory-presets.sha256").write_bytes(manifest)
        for name in names:
            source = SCRIPTS.parent / "presets" / name
            (self.root / "presets" / name).write_bytes(source.read_bytes())
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        staged = self.old / "Contents/Resources/presets"
        self.assertEqual({p.name for p in staged.iterdir()}, names)

    def test_bad_factory_preset_manifest_preserves_previous_bundle(self):
        manifest = self.root / "scripts/factory-presets.sha256"
        row = manifest.read_text()
        for invalid in ("", row * 2, row.replace("example.json", "../reference/calibration/pot_law.json")):
            with self.subTest(invalid=invalid):
                manifest.write_text(invalid)
                result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
                self.assertNotEqual(result.returncode, 0)
                self.assert_old_untouched()

    def test_private_presets_stay_out_of_exports_and_checkouts_without_git(self):
        (self.root / "presets/private.json").write_text("private")
        for checkout in (False, True):
            with self.subTest(checkout=checkout):
                if checkout:
                    (self.root / ".git").mkdir()
                result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
                self.assertEqual(result.returncode, 0, result.stderr)
                presets = self.old / "Contents/Resources/presets"
                self.assertEqual({p.name: p.read_text() for p in presets.iterdir()}, {"example.json": "{}"})

    def test_factory_preset_drops_executable_mode_and_local_metadata(self):
        source = self.root / "presets/example.json"
        source.chmod(0o755)
        attribute = "com.example.ps3300-test"
        if sys.platform == "darwin":
            subprocess.run(["/usr/bin/xattr", "-w", attribute, "private", source], check=True)
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        saved = self.old / "Contents/Resources/presets/example.json"
        self.assertEqual(saved.read_bytes(), source.read_bytes())
        with self.subTest(field="mode"):
            self.assertEqual(saved.stat().st_mode & 0o777, 0o644)
            self.assertEqual(source.stat().st_mode & 0o777, 0o755)
        if sys.platform == "darwin":
            self.assertIn(attribute, subprocess.check_output(["/usr/bin/xattr", source], text=True))
            self.assertNotIn(attribute, subprocess.check_output(["/usr/bin/xattr", saved], text=True))

    def test_modified_or_linked_factory_presets_preserve_the_previous_bundle(self):
        preset = self.root / "presets/example.json"
        for state in ("missing", "empty", "modified", "linked"):
            with self.subTest(state=state):
                preset.unlink(missing_ok=True)
                if state == "linked":
                    preset.symlink_to(self.root / "reference/calibration/pot_law.json")
                elif state != "missing":
                    preset.write_text("" if state == "empty" else "private")
                result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("preset", result.stderr)
                self.assert_old_untouched()

    def test_missing_calibration_preserves_the_old_bundle(self):
        (self.root / "reference/calibration/pot_law.json").unlink()
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertNotEqual(result.returncode, 0)
        self.assert_old_untouched()

    def test_unapproved_assets_preserve_the_old_app_and_installer(self):
        self.installer_tools()
        product = self.out / "PS-3300-7-201.pkg"
        product.write_bytes(b"previous installer")
        (self.root / "assets").mkdir()
        for rel, body in (("reference/calibration/pot_law.json", b"{}"), ("assets/PS-3300-Workstation.icns", b"icon")):
            source = self.root / rel
            source.write_bytes(b"private")
            for script in (DIRECT, LOCAL, "package_macos.sh"):
                with self.subTest(rel=rel, script=script):
                    result = self.bundle(script, "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("bundle-assets.sha256", result.stderr)
                    self.assert_old_untouched(product)
                    self.assertEqual(product.read_bytes(), b"previous installer")
            source.write_bytes(body)

    def test_linked_assets_refused_even_with_matching_bytes(self):
        (self.root / "assets").mkdir()
        (self.root / "assets/PS-3300-Workstation.icns").write_bytes(b"icon")
        for rel in ("reference", "reference/calibration", "reference/calibration/pot_law.json",
                    "assets", "assets/PS-3300-Workstation.icns", "scripts/bundle-assets.sha256"):
            with self.subTest(rel=rel):
                src = self.root / rel
                saved = src.rename(self.root / "saved")
                src.symlink_to(saved)
                result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
                src.unlink()
                saved.rename(src)
                self.assertNotEqual(result.returncode, 0)
                self.assert_old_untouched()

    def test_reviewed_assets_lose_local_metadata(self):
        (self.root / "assets").mkdir()
        assets = ["reference/calibration/pot_law.json"]
        icon = "assets/PS-3300-Workstation.icns"
        if (SCRIPTS.parent / icon).is_file():
            assets.append(icon)
        attr = "com.example.ps3300-test"
        for rel in assets:
            src = self.root / rel
            src.write_bytes((SCRIPTS.parent / rel).read_bytes())
            src.chmod(0o755)
            if sys.platform == "darwin":
                subprocess.run(["/usr/bin/xattr", "-w", attr, "private", src], check=True)
        manifest = "scripts/bundle-assets.sha256"
        (self.root / manifest).write_bytes((SCRIPTS.parent / manifest).read_bytes())
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        plist = plistlib.loads((self.old / "Contents/Info.plist").read_bytes())
        # The name the plist gives has to be the file that was copied, or Finder shows no icon.
        self.assertEqual(plist.get("CFBundleIconFile"), Path(icon).stem if icon in assets else None)
        for rel in assets:
            src = self.root / rel
            saved = self.old / "Contents/Resources" / src.name
            self.assertEqual(saved.read_bytes(), src.read_bytes())
            self.assertEqual(saved.stat().st_mode & 0o777, 0o644)
            if sys.platform == "darwin":
                self.assertIn(attr, subprocess.check_output(["/usr/bin/xattr", src], text=True))
                self.assertNotIn(attr, subprocess.check_output(["/usr/bin/xattr", saved], text=True))

    def test_each_script_puts_the_licence_files_in_the_app(self):
        for script in (DIRECT, LOCAL):
            with self.subTest(script=script):
                result = self.bundle(script, "echo 'ps3300 0.1.0'")
                self.assertEqual(result.returncode, 0, result.stderr)
                for name in LICENCES:
                    saved = self.old / "Contents/Resources" / name
                    self.assertEqual(saved.read_text(), name + " text")
                    self.assertEqual(saved.stat().st_mode & 0o777, 0o644)

    def test_missing_empty_or_linked_licence_files_preserve_app_and_installer(self):
        self.installer_tools()
        product = self.out / "PS-3300-7-201.pkg"
        product.write_bytes(b"previous installer")
        for name in LICENCES:
            source = self.root / name
            for state in ("missing", "empty", "linked"):
                source.unlink(missing_ok=True)
                if state == "linked":
                    source.symlink_to(self.root / "reference/calibration/pot_law.json")
                elif state == "empty":
                    source.write_text("")
                for script in (DIRECT, LOCAL, "package_macos.sh"):
                    with self.subTest(name=name, state=state, script=script):
                        result = self.bundle(script, "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(f"licence file: {name}", result.stderr)
                        self.assert_old_untouched(product)
                        self.assertEqual(product.read_bytes(), b"previous installer")
            source.unlink()
            source.write_text(name + " text")

    def test_the_installer_refuses_an_app_without_the_licence_files(self):
        self.installer_tools()
        bundler = self.root / "scripts" / DIRECT
        script = bundler.read_text()
        for name in LICENCES:
            with self.subTest(name=name):
                bundler.write_text(script + f'\nrm "$app/Contents/Resources/{name}"\n')
                result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"The app has no {name} in it", result.stderr)

    def test_the_licence_files_are_in_the_checkout(self):
        for name in LICENCES:
            self.assertGreater((SCRIPTS.parent / name).stat().st_size, 0, name)

    def test_bundle_copies_only_the_synthetic_corpus(self):
        (self.corpus / "private.wav").write_text("do not distribute")
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        folder = self.old / "Contents/Resources/corpus/voice"
        self.assertTrue(folder.is_dir())
        self.assertEqual({p.name: p.read_text() for p in folder.iterdir()}, {name: name for name in CORPUS})

    def test_bundle_matches_the_reviewed_synthetic_corpus(self):
        source = SCRIPTS.parent / "corpus/voice"
        for name in CORPUS:
            self.assertFalse((source / name).is_symlink())
            (self.corpus / name).write_bytes((source / name).read_bytes())
        manifest = (SCRIPTS / "voice-corpus.sha256").read_bytes()
        (self.root / "scripts/voice-corpus.sha256").write_bytes(manifest)
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        saved = self.old / "Contents/Resources/corpus/voice"
        for name in CORPUS:
            self.assertEqual((saved / name).read_bytes(), (source / name).read_bytes())

    def test_substituted_voice_take_preserves_app_and_installer(self):
        self.installer_tools()
        product = self.out / "PS-3300-7-201.pkg"
        product.write_bytes(b"previous installer")
        (self.corpus / "sing1.wav").write_bytes(b"private take")
        for script in (DIRECT, LOCAL, "package_macos.sh"):
            with self.subTest(script=script):
                result = self.bundle(script, "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("voice-corpus.sha256", result.stderr)
                self.assert_old_untouched(product)
                self.assertEqual(product.read_bytes(), b"previous installer")

    def test_synthetic_take_drops_local_metadata_and_executable_mode(self):
        source = self.corpus / "sing2.wav"
        source.chmod(0o755)
        attribute = "com.example.ps3300-test"
        if sys.platform == "darwin":
            subprocess.run(["/usr/bin/xattr", "-w", attribute, "private", source], check=True)
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        saved = self.old / "Contents/Resources/corpus/voice/sing2.wav"
        self.assertEqual(saved.stat().st_mode & 0o777, 0o644)
        self.assertEqual(saved.read_bytes(), source.read_bytes())
        if sys.platform == "darwin":
            self.assertIn(attribute, subprocess.check_output(["/usr/bin/xattr", source], text=True))
            self.assertNotIn(attribute, subprocess.check_output(["/usr/bin/xattr", saved], text=True))

    def test_bundle_refuses_missing_or_linked_corpus_takes(self):
        take = self.corpus / "sing1b.wav"
        take.unlink()
        for linked in (False, True):
            with self.subTest(linked=linked):
                if linked:
                    take.symlink_to(self.root / "presets/example.json")
                result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(take.name, result.stderr)
                self.assertTrue((self.old / "previous").is_file())

    def installer_tools(self):
        tools = self.root / "scripts"
        checker = "check_numbered_macos.py"
        (tools / checker).write_bytes((SCRIPTS / checker).read_bytes())
        (self.root / "driver").mkdir()
        executable(self.root / "driver/build.sh", """
touch "$HOME/driver-built"
contents="$PS3300_PACKAGE_STAGE/built-driver/PS3300Call.driver/Contents"
mkdir -p "$contents/MacOS"
echo 'inert driver' > "$contents/MacOS/PS3300Call"
chmod 755 "$contents/MacOS/PS3300Call"
cat > "$contents/Info.plist" <<XML
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>${DRIVER_ID:-org.ps3300.call}</string>
<key>CFBundleExecutable</key><string>${DRIVER_EXECUTABLE:-PS3300Call}</string>
<key>CFBundleVersion</key><string>${DRIVER_BUILD:-${PS3300_PACKAGE_BUILD:-1}}</string>
<key>CFPlugInFactories</key><dict>
  <key>13F021A1-6ADC-407A-8845-6C145DC8957D</key><string>${DRIVER_FACTORY:-PS3300Call_Create}</string>
</dict>
<key>CFPlugInTypes</key><dict>
  <key>${DRIVER_TYPE:-443ABAB8-E7B3-491A-B985-BEB9187030DB}</key>
  <array><string>${DRIVER_TYPE_FACTORY:-13F021A1-6ADC-407A-8845-6C145DC8957D}</string></array>
</dict>
</dict></plist>
XML
""")
        executable(tools / "lipo", """
case "$2" in
    */PS3300Call) echo "${CALL_ARCHS:-x86_64 arm64}" ;;
    *) echo "${APP_ARCHS:-arm64}" ;;
esac
""")
        executable(tools / "otool", """
version=14
platform=1
case "$4" in
    */PS3300Call)
        version=${CALL_MIN:-11.0}
        platform=${CALL_PLATFORM:-1}
        if [ "${CALL_FAIL:-}" = "$2" ]; then exit 1; fi ;;
esac
build() {
    echo 'cmd LC_BUILD_VERSION'
    echo 'cmdsize 32'
    echo "platform $platform"
    echo "minos $1"
}
if [ "$2" = all ] && [ "${APP_ARCHS:-}" = "arm64 x86_64" ]; then build 13; fi
if [ "$2" = x86_64 ] && [ "${4##*/}" = ps3300 ]; then version=13; fi
build "$version"
""")
        executable(tools / "strings", 'for file do :; done; cat "$file"')
        executable(tools / "lsbom", r"""
if [ "$2" = m ]; then
    echo 40755
    if [ "$(cat "$3")" = "${BAD_MODE:-}" ]; then echo 100600; else echo 100644; fi
    exit 0
fi
[ "$2" = fmug ] || exit 2
row() {
    mode=100755 uid=0 gid=0
    if [ "$1" = "${BAD_BOM:-}" ]; then
        case "$FAULT" in
            missing) return 0 ;;
            owner) uid=501 ;;
            group) gid=20 ;;
            duplicate) printf './%s\t100755\t0\t0\n' "$1" ;;
            *) mode=100644 ;;
        esac
    fi
    printf './%s\t%s\t%s\t%s\n' "$1" "$mode" "$uid" "$gid"
}
if [ "$(cat "$3")" = app.pkg ]; then
    row PS-3300.app/Contents/MacOS/ps3300
    if [ "$PS3300_PACKAGE_RELEASE" = no ]; then row PS-3300.app/Contents/MacOS/PS-3300; fi
    row PS-3300.app/Contents/Resources/PS3300Call.driver/Contents/MacOS/PS3300Call
else
    row PS3300Call.driver/Contents/MacOS/PS3300Call
fi
""")
        executable(tools / "ditto", 'cp -R "$1" "$2"')
        executable(tools / "plutil", """
if [ "$1 $2 $3 $4" = "-replace 0.BundleHasStrictIdentifier -bool YES" ]; then
    touch "$5.strict"
fi
echo 7
""")
        executable(tools / "pkgbuild", """
[ "$1" = "--root" ] || exit 0
for file do :; done
case "$file" in
    */app.pkg) [ "$5" = "--scripts" ] && [ "$6" = "$PS3300_PACKAGE_STAGE/app-scripts" ] || exit 1 ;;
    */driver.pkg) [ "$5" = "--scripts" ] && [ "$6" = "$PS3300_PACKAGE_STAGE/driver-scripts" ] || exit 1 ;;
esac
touch "$file"
""")
        executable(tools / "pkgutil", """
set -e
case "$1" in
    --expand) mkdir "$3" && basename "$2" > "$3/Bom" ;;
    --expand-full)
        for part in app driver; do
            mkdir -p "$3/$part.pkg"
            echo "$part.pkg" > "$3/$part.pkg/Bom"
            cp -Rp "$PS3300_PACKAGE_STAGE/$part" "$3/$part.pkg/Payload"
            cp -R "$PS3300_PACKAGE_STAGE/$part-scripts" "$3/$part.pkg/Scripts"
        done
        if [ -n "${BAD_PAYLOAD:-}" ]; then chmod 644 "$3/$BAD_PAYLOAD"; fi
        trigger='<pkg-info><scripts><postinstall file="./postinstall" timeout="600"/></scripts></pkg-info>'
        # pkgutil --expand-full shows two records per receipt in Distribution.
        n="${PS3300_PACKAGE_BUILD:-7}"
        app=local.ps3300.workstation.app
        driver=local.ps3300.call-driver
        app_strict=
        driver_strict=
        if [ -f "$PS3300_PACKAGE_STAGE/app.plist.strict" ]; then
            app_strict='<bundle id="local.ps3300.workstation"/>'
        fi
        if [ -f "$PS3300_PACKAGE_STAGE/driver.plist.strict" ]; then
            driver_strict='<bundle id="org.ps3300.call"/>'
        fi
        case "${STRICT_FAULT:-}" in
            app) app_strict= ;;
            driver) driver_strict= ;;
            wrong) driver_strict="$app_strict" ;;
            extra) app_strict="$app_strict$driver_strict" ;;
        esac
        cat > "$3/app.pkg/PackageInfo" <<XML
<pkg-info identifier="${APP_RECEIPT:-$app}" version="$n" install-location="${APP_LOCATION:-/Applications}" relocatable="false">
  <bundle path="./PS-3300.app" id="local.ps3300.workstation" CFBundleVersion="$n"/>
  <bundle-version><bundle id="${APP_VERSION_ID:-local.ps3300.workstation}"/></bundle-version>
  <upgrade-bundle><bundle id="local.ps3300.workstation"/></upgrade-bundle>
  <strict-identifier>$app_strict</strict-identifier>
  <bundle path="./PS-3300.app/Contents/Resources/PS3300Call.driver" id="org.ps3300.call" CFBundleVersion="${NESTED_BUILD:-$n}"/>
  <scripts><preinstall file="./preinstall" timeout="600"/></scripts>
</pkg-info>
XML
        call_guard="$3/driver.pkg/Scripts/preinstall"
        call_pre=
        if [ -f "$call_guard" ]; then
            chmod 755 "$call_guard"
            cp "$call_guard" "$HOME/call-guard"
            call_pre='<preinstall file="./preinstall" timeout="600"/>'
        fi
        case "${SCRIPT_FAULT:-}" in
            callskip) call_pre= ;;
            callother) call_pre='<preinstall file="./other"/>' ;;
            calldouble) call_pre="$call_pre$call_pre" ;;
        esac
        cat > "$3/driver.pkg/PackageInfo" <<XML
<pkg-info identifier="$driver" version="${RECEIPT_BUILD:-$n}" install-location="/Library/Audio/Plug-Ins/HAL" relocatable="false">
  <bundle path="./PS3300Call.driver" id="org.ps3300.call" CFBundleVersion="$n"/>
  <bundle-version><bundle id="${DRIVER_VERSION_ID:-org.ps3300.call}"/></bundle-version>
  <upgrade-bundle><bundle id="${DRIVER_UPGRADE_ID:-org.ps3300.call}"/></upgrade-bundle>
  <strict-identifier>$driver_strict</strict-identifier>
  <scripts>$call_pre<postinstall file="./postinstall" timeout="600"/></scripts>
</pkg-info>
XML
        flat='<line choice="app"/><line choice="driver"/>'
        cat > "$3/Distribution" <<XML
<installer-gui-script>
  <options customize="${CUSTOMIZE:-allow}" hostArchitectures="${HOST_ARCHS:-arm64}"/>
  <volume-check><allowed-os-versions><os-version min="${OS_MIN:-14}"/>${EXTRA_OS:-}</allowed-os-versions></volume-check>
  <domains enable_localSystem="true" enable_anywhere="${ALLOW_ANYWHERE:-false}" enable_currentUserHome="${ALLOW_HOME:-false}"/>
  <choices-outline>${OUTLINE:-$flat}</choices-outline>
  <choice id="app" start_selected="true" start_enabled="${APP_ENABLED:-false}"><pkg-ref id="$app"/></choice>
  <choice id="driver" start_selected="${DRIVER_SELECTED:-false}" ${DRIVER_VISIBILITY:-}><pkg-ref id="${CHOICE_REF:-$driver}">${CHOICE_FILE:-}</pkg-ref></choice>
  <pkg-ref id="$app" version="$n">#app.pkg</pkg-ref>
  <pkg-ref id="$driver" version="$n" ${DRIVER_ACTIVE:-}>#${DRIVER_TARGET:-driver.pkg}</pkg-ref>
  <pkg-ref id="$app"><bundle-version>
    <bundle path="PS-3300.app" id="local.ps3300.workstation" CFBundleVersion="$n"/>
    <bundle path="PS-3300.app/Contents/Resources/PS3300Call.driver" id="org.ps3300.call" CFBundleVersion="${DIST_BUILD:-$n}"/>
  </bundle-version></pkg-ref>
  <pkg-ref id="$driver"><bundle-version>
    <bundle path="PS3300Call.driver" id="org.ps3300.call" CFBundleVersion="$n"/>
  </bundle-version></pkg-ref>
</installer-gui-script>
XML
        guard="$3/app.pkg/Scripts/preinstall"
        chmod 755 "$guard" "$3/driver.pkg/Scripts/postinstall"
        case "${SCRIPT_FAULT:-}" in
            apptrigger) echo "$trigger" > "$3/app.pkg/PackageInfo" ;;
            notguarded) echo '<pkg-info/>' > "$3/app.pkg/PackageInfo" ;;
            unguarded) rm "$guard" ;;
            tampered) echo changed >> "$guard" ;;
            guardmode) chmod 777 "$guard" ;;
            guardlink) ln -sf "$PS3300_PACKAGE_STAGE/app-scripts/preinstall" "$guard" ;;
            callmissing) rm "$call_guard" ;;
            callmode) chmod 644 "$call_guard" ;;
            calllink) ln -sf "$PS3300_PACKAGE_STAGE/driver-scripts/preinstall" "$call_guard" ;;
            callchanged) echo changed >> "$call_guard" ;;
            callstaged)
                echo changed >> "$PS3300_PACKAGE_STAGE/driver-scripts/preinstall"
                echo changed >> "$call_guard" ;;
            notrigger) echo '<pkg-info/>' > "$3/driver.pkg/PackageInfo" ;;
            misdirect) echo '<pkg-info><scripts><postinstall file="./other"/></scripts></pkg-info>' > "$3/driver.pkg/PackageInfo" ;;
            writable) chmod 777 "$3/driver.pkg/Scripts/postinstall" ;;
            app) cp -R "$3/driver.pkg/Scripts" "$3/app.pkg/Scripts" ;;
            missing) rm "$3/driver.pkg/Scripts/postinstall" ;;
            changed) echo changed >> "$3/driver.pkg/Scripts/postinstall" ;;
            nonexec) chmod 644 "$3/driver.pkg/Scripts/postinstall" ;;
            linked) ln -sf "$PS3300_PACKAGE_STAGE/driver-scripts/postinstall" "$3/driver.pkg/Scripts/postinstall" ;;
        esac
        if [ -f "$HOME/corrupt" ]; then touch "$3/driver.pkg/Payload/extra"; fi ;;
    --check-signature)
        echo "1. ${SIGNER_OVERRIDE:-$PS3300_INSTALLER_SIGN_AS}"
        echo "2. ${ISSUER_OVERRIDE:-Developer ID Certification Authority}"
        echo "3. Apple Root CA" ;;
    *) exit 2 ;;
esac
""")
        executable(tools / "productbuild", """
for file do :; done
cp "$PS3300_PACKAGE_STAGE/distribution.xml" "$HOME/assembled"
cp "$PS3300_PACKAGE_STAGE/app/PS-3300.app/Contents/MacOS/ps3300" "$HOME/assembled-cli"
cp "$PS3300_PACKAGE_STAGE/app/PS-3300.app/Contents/Info.plist" "$file"
echo "$*" > "$HOME/product-args"
""")

    def test_numbered_installer_checks_expanded_identities_locations_and_choices(self):
        self.installer_tools()

        def build(**fault):
            return self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'",
                               PS3300_PACKAGE_BUILD="201", **fault)

        result = build()
        self.assertEqual(result.returncode, 0, result.stderr)
        product = self.out / "PS-3300-7-201.pkg"
        for key, value in (
            ("APP_RECEIPT", "other.app"), ("APP_LOCATION", "/Other"), ("RECEIPT_BUILD", "200"),
            ("NESTED_BUILD", "200"), ("DIST_BUILD", "200"), ("DRIVER_TARGET", "app.pkg"),
            ("DRIVER_SELECTED", "true"), ("APP_ENABLED", "true"), ("CHOICE_REF", "other.driver"),
            # Both driver copies agree with one another, yet disagree with the receipts.
            ("DRIVER_BUILD", "200"), ("DRIVER_ID", "other.driver"),
            ("DRIVER_EXECUTABLE", "Missing"), ("ALLOW_ANYWHERE", "true"), ("ALLOW_HOME", "true"),
            # The driver selftest calls the factory directly. Check the HAL lookup chain too.
            ("DRIVER_FACTORY", "Missing"), ("DRIVER_TYPE", "00000000-0000-0000-0000-000000000000"),
            ("DRIVER_TYPE_FACTORY", "00000000-0000-0000-0000-000000000000"),
            ("APP_VERSION_ID", "other.app"), ("DRIVER_VERSION_ID", "other.driver"),
            ("DRIVER_UPGRADE_ID", "other.driver"), ("CUSTOMIZE", "never"),
            ("STRICT_FAULT", "app"), ("STRICT_FAULT", "driver"),
            ("STRICT_FAULT", "wrong"), ("STRICT_FAULT", "extra"),
            ("DRIVER_VISIBILITY", 'start_visible="false"'), ("DRIVER_VISIBILITY", 'visible="false"'),
            ("OUTLINE", '<line choice="app"><line choice="driver"/></line>'),
            ("CHOICE_FILE", "#app.pkg"), ("DRIVER_ACTIVE", 'active="false"'),
        ):
            with self.subTest(field=key, value=value):
                product.write_text("last good")
                result = build(**{key: value})
                self.assertNotEqual(result.returncode, 0, result.stderr)
                self.assertEqual(product.read_text(), "last good")

    def test_numbered_installer_matches_platforms_before_replacement(self):
        self.installer_tools()

        def build(**fault):
            return self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'",
                               PS3300_PACKAGE_BUILD="201", **fault)

        # A universal app needs the newer of its two deployment targets.
        universal = dict(APP_ARCHS="arm64 x86_64", HOST_ARCHS="arm64,x86_64")
        result = build(**universal)
        self.assertEqual(result.returncode, 0, result.stderr)
        product = self.out / "PS-3300-7-201.pkg"
        for fault in (
            dict(HOST_ARCHS="arm64,x86_64"), dict(HOST_ARCHS="arm64,arm64"),
            dict(OS_MIN="13"), dict(OS_MIN="14.0.1"), dict(EXTRA_OS='<os-version min="11"/>'),
            # Both copies of Call can agree and still be unusable.
            dict(CALL_ARCHS="x86_64"), dict(CALL_MIN="14.1"), dict(CALL_PLATFORM="2"),
            dict(**universal, CALL_ARCHS="arm64"), dict(**universal, CALL_FAIL="x86_64"),
        ):
            with self.subTest(fault=fault):
                product.write_text("last good")
                result = build(**fault)
                self.assertNotEqual(result.returncode, 0, result.stderr)
                self.assertEqual(product.read_text(), "last good")

    def test_installer_requires_app_entry_point_and_microphone_purpose(self):
        self.installer_tools()
        script = self.root / "scripts" / DIRECT
        source = script.read_text()
        product = self.out / "PS-3300-7-201.pkg"
        product.write_text("previous")
        for key, replacement in (("CFBundleExecutable", "Missing"), ("NSMicrophoneUsageDescription", "  ")):
            with self.subTest(key=key):
                # Change the bundle input, so the staging and expanded copies still agree.
                altered = re.sub(rf"<key>{key}</key><string>[^<]*</string>",
                                 f"<key>{key}</key><string>{replacement}</string>", source)
                self.assertNotEqual(source, altered)
                script.write_text(altered)
                result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
                self.assertNotEqual(result.returncode, 0, result.stderr)
                self.assertIn(key, result.stderr)
                self.assertEqual(product.read_text(), "previous")

    def test_modified_factory_preset_stops_installer_before_replacement(self):
        self.installer_tools()
        product = self.out / "PS-3300-7-201.pkg"
        product.write_text("previous")
        (self.root / "presets/example.json").write_text("personal patch")
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("preset", result.stderr)
        self.assertFalse((self.root / "assembled").exists())
        self.assertEqual(product.read_text(), "previous")

    def test_call_component_has_the_same_idle_guard_even_without_app_selection(self):
        self.installer_tools()
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", PS3300_PACKAGE_BUILD="201")
        self.assertEqual(result.returncode, 0, result.stderr)
        source = (self.root / "scripts/package_macos.sh").read_text()
        expected = source.split("<<'PRE'\n", 1)[1].split("\nPRE\n", 1)[0] + "\n"
        guard = self.root / "call-guard"
        self.assertTrue(guard.is_file(), "driver-only selection lacks the preinstall guard")
        self.assertEqual(guard.read_text(), expected)

    def test_installer_checks_both_component_scripts_before_replacement(self):
        self.installer_tools()
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        product = self.out / "PS-3300-7.pkg"
        for fault in ("callskip", "callother", "calldouble", "callmissing", "callmode", "calllink",
                      "callchanged", "callstaged", "app", "missing", "changed", "nonexec", "linked", "apptrigger", "notrigger",
                      "misdirect", "writable", "notguarded", "unguarded", "tampered", "guardmode", "guardlink"):
            with self.subTest(fault=fault):
                product.write_text("previous")
                result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", SCRIPT_FAULT=fault)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(product.read_text(), "previous")

    def test_preinstall_serializes_component_readers_and_stops_on_lock_failure(self):
        source = (SCRIPTS / "package_macos.sh").read_text()
        body = source.split("<<'PRE'\n", 1)[1].split("\nPRE\n", 1)[0]
        body = body.replace("/Applications/PS-3300.app", "$PWD/output/PS-3300.app")
        body = body.replace("/usr/sbin/lsof", "holders_stub")
        self.assertNotIn("/Applications", body)
        executable(self.installed.with_name("PS-3300"), "exit 9")

        def run(script):
            return subprocess.run(["/bin/sh", "-c", script, "preinstall", "app.pkg", "/Applications", "/"],
                                  cwd=self.root, capture_output=True, text=True, timeout=15)

        # An unavailable utility retains the original, strict reader check.
        idle = 'holders_stub() { echo "$$"; }\n'
        missing = body.replace("/usr/bin/lockf", '"$PWD/no-lock-tool"')
        self.assertEqual(run(idle + missing).returncode, 0)
        self.assertNotEqual(run('holders_stub() { echo "$$"; echo 4242; }\n' + missing).returncode, 0)
        # Older lockf reports EX_USAGE for descriptor syntax. Keep all
        # holder checks in that case. Other errors must stop before a scan.
        utility = body.replace("/usr/bin/lockf", '"$PWD/lock-helper"')
        executable(self.root / "lock-helper", "exit 64")
        self.assertEqual(run(idle + utility).returncode, 0)
        self.assertNotEqual(run('holders_stub() { echo "$$"; echo 4242; }\n' + utility).returncode, 0)
        for code in (1, 71, 73, 75):
            executable(self.root / "lock-helper", f"exit {code}")
            failure = run(idle + utility)
            self.assertNotEqual(failure.returncode, 0)
            self.assertIn("PS-3300", failure.stderr)
        if sys.platform == "darwin" and Path("/usr/bin/lockf").is_file():
            probe = run('exec 8<"$PWD/output/PS-3300.app"\n/usr/bin/lockf -s -t 0 8')
            if probe.returncode == 64:
                self.assertEqual(run(idle + body).returncode, 0)
                return
            self.assertEqual(probe.returncode, 0, probe.stderr)
            # Probe contention inside both scans, without racing two timers.
            result = run(r'''
holders_stub() {
    rc=0
    /usr/bin/lockf -ksn -t 0 "$app" /usr/bin/true || rc=$?
    [ "$rc" = 75 ] || return 1
    echo "${3##*/}" >> "$PWD/locks"
    echo "$$"
}
''' + body)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((self.root / "locks").read_text().splitlines(), ["PS-3300", "ps3300"])

    def test_app_preinstall_requires_positive_idle_readings_before_upgrade(self):
        source = (SCRIPTS / "package_macos.sh").read_text()
        body = source.split("<<'PRE'\n", 1)[1].split("\nPRE\n", 1)[0]
        # A stub cannot see macOS sh's saved descriptor when 9<&- is
        # applied to a command. Close it in the substitution shell first.
        self.assertIn("$(exec 9<&-; /usr/sbin/lsof ", body)
        body = body.replace("/Applications/PS-3300.app", "$PWD/output/PS-3300.app")
        body = body.replace("/usr/sbin/lsof", "holders_stub")
        self.assertNotIn("/Applications", body)
        self.assertNotIn("lsof -", body)
        stubs = r"""
holders_stub() {
    [ "$1 $2" = "-t +w" ] || return 2
    [ "${3##*/}" != "$CHECK" ] && { echo "$$"; return 0; }
    case "$SCAN" in
        empty) return 0 ;;
        error) echo "$$"; return 1 ;;
        warning) echo warning >&2 ;;
        busy) echo 123456789 ;;
        wrong) echo 123456789; return 0 ;;
    esac
    echo "$$"
}
"""

        def check(ok, scan="", name="ps3300", target=("/",)):
            result = subprocess.run(
                ["/bin/sh", "-c", stubs + body, "preinstall", "app.pkg", "/Applications", *target],
                cwd=self.root, capture_output=True, text=True,
                env={"PATH": "/nonexistent", "CHECK": name, "SCAN": scan},
            )
            self.assertEqual(result.returncode == 0, ok, result.stderr)
            if not ok:
                self.assertIn("PS-3300", result.stderr)

        check(True)  # Native-only release bundle.
        launcher = self.installed.with_name("PS-3300")
        executable(launcher, "exit 9")
        check(True)
        for name in ("PS-3300", "ps3300"):
            for scan in ("empty", "error", "warning", "busy", "wrong"):
                with self.subTest(name=name, scan=scan):
                    check(False, scan, name)
        for target in ((), ("",), ("/Volumes/Other",)):
            check(False, target=target)
        self.installed.unlink()
        check(False)
        self.installed.symlink_to(launcher)
        check(False)
        moved = self.old.rename(self.root / "previous")
        check(True, "error")  # A fresh install has no previous executable to scan.
        self.old.symlink_to(moved)
        check(False)

    def test_call_postinstall_only_restarts_host_audio_for_an_explicit_root(self):
        # Use only the isolated shell fixture. Never run a system audio command.
        source = (SCRIPTS / "package_macos.sh").read_text()
        body = source.split("<<'POST'\n", 1)[1].split("\nPOST\n", 1)[0]
        body = body.replace("/usr/bin/killall", "restart_stub").replace("/usr/bin/pgrep", "running_stub")
        self.assertNotIn("killall", body)
        self.assertNotIn("pgrep", body)
        stubs = r"""
restart_stub() { echo "restart $*"; return "$RESTART"; }
running_stub() { return "$RUNNING"; }
"""
        for target, restart, running, ok in (
            ([], 0, 0, False), ([""], 0, 0, False), (["/Volumes/Other"], 0, 0, True),
            (["/"], 0, 0, True), (["/"], 1, 0, False), (["/"], 1, 1, True), (["/"], 1, 2, False),
        ):
            with self.subTest(target=target, restart=restart, running=running):
                result = subprocess.run(
                    ["/bin/sh", "-c", stubs + body, "postinstall", "driver.pkg", "HAL", *target],
                    cwd=self.root, capture_output=True, text=True,
                    env={"PATH": "/nonexistent", "RESTART": str(restart), "RUNNING": str(running)},
                )
                self.assertEqual(result.stdout.splitlines(), ["restart coreaudiod"] if target == ["/"] else [])
                self.assertEqual(result.returncode == 0, ok, result.stderr)
                if not ok:
                    self.assertIn("PS-3300 Call", result.stderr)

    def test_installer_bundles_only_the_inspected_executable_when_build_is_replaced(self):
        self.installer_tools()
        # The driver runs after the path scan but before --version and bundling.
        # Model another build atomically replacing the executable at that point.
        replacement = self.root / "replacement"
        executable(replacement, """touch "$HOME/ran-replacement"
echo 'ps3300 0.1.0' # /Users/example/private-build
""")
        build = self.root / "driver/build.sh"
        with build.open("a") as script:
            script.write('cp "$HOME/ps3300" "$HOME/original" && mv "$HOME/replacement" "$HOME/ps3300"\n')
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("/Users/example/private-build", self.cli.read_text())
        self.assertFalse((self.root / "ran-replacement").exists())
        self.assertEqual((self.root / "assembled-cli").read_bytes(), (self.root / "original").read_bytes())

    def test_installer_refuses_private_build_paths_and_failed_inspection(self):
        self.installer_tools()
        for path in ("/private/tmp/build", "/Users/example/.cargo", None):
            with self.subTest(path=path):
                if path is None:
                    executable(self.root / "scripts/strings", "echo clean; exit 1")
                result = self.bundle("package_macos.sh", f"echo 'ps3300 0.1.0' # {path}")
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((self.root / "driver-built").exists())
                self.assertFalse((self.root / "assembled").exists())

    def test_installer_checks_binary_bytes_when_strings_reports_clean(self):
        self.installer_tools()
        executable(self.root / "scripts/strings", "echo clean")
        for path in ("/private/tmp/build", "/Users/example/.cargo"):
            with self.subTest(path=path):
                result = self.bundle("package_macos.sh", f"echo 'ps3300 0.1.0'\nexit 0\n# \0{path}\0")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Private build path", result.stderr)
                self.assertFalse((self.root / "driver-built").exists())
                self.assertFalse((self.root / "assembled").exists())

    def test_installer_refuses_failed_binary_byte_scan(self):
        self.installer_tools()
        executable(self.root / "scripts/grep", "exit 2")
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Could not inspect the binary", result.stderr)
        self.assertFalse((self.root / "driver-built").exists())
        self.assertFalse((self.root / "assembled").exists())

    def test_installer_checks_both_payloads_before_distribution(self):
        self.installer_tools()
        for component in ("app.pkg", "driver.pkg", "neither"):
            with self.subTest(component=component):
                result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", BAD_MODE=component)
                self.assertEqual(result.returncode == 0, component == "neither", result.stderr)
                self.assertEqual((self.root / "assembled").exists(), component == "neither")
                if component != "neither":
                    self.assertIn(component, result.stderr)

    def test_installer_requires_named_executables_before_replacement(self):
        self.installer_tools()
        product = self.out / "PS-3300-7.pkg"
        for component, path in (
            ("app", "PS-3300.app/Contents/MacOS/ps3300"),
            ("app", "PS-3300.app/Contents/MacOS/PS-3300"),
            ("app", "PS-3300.app/Contents/Resources/PS3300Call.driver/Contents/MacOS/PS3300Call"),
            ("driver", "PS3300Call.driver/Contents/MacOS/PS3300Call"),
        ):
            faults = ["payload", "bom"]
            if path.endswith("/ps3300"):
                faults.extend(["missing", "duplicate", "owner", "group"])
            for fault in faults:
                with self.subTest(path=path, fault=fault):
                    product.write_text("previous")
                    env = ({"BAD_PAYLOAD": f"{component}.pkg/Payload/{path}"} if fault == "payload"
                           else {"BAD_BOM": path, "FAULT": fault})
                    result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", **env)
                    self.assertNotEqual(result.returncode, 0, result.stderr)
                    self.assertIn(path, result.stderr)
                    self.assertEqual(product.read_text(), "previous")

    def test_installer_refuses_partial_or_empty_platform_inspection(self):
        self.installer_tools()
        tools = self.root / "scripts"
        for command, output in (("otool", "echo LC_BUILD_VERSION; echo 'minos 14'; exit 1"),
                                ("otool", "echo empty"), ("lipo", "echo arm64; exit 1"),
                                ("lipo", "echo arm64 x86_64")):
            with self.subTest(command=command, output=output):
                executable(tools / "otool", "echo LC_BUILD_VERSION; echo 'minos 14'")
                executable(tools / command, output)
                result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'")
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((self.root / "driver-built").exists())

    def test_installer_upgrades_and_preserves_previous_on_bad_payload(self):
        self.installer_tools()
        for number in ("0", "004", "-1", "1.1", "10000"):
            result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'",
                                 PS3300_PACKAGE_BUILD=number)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((self.root / "driver-built").exists())
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'",
                             PS3300_PACKAGE_BUILD="201")
        self.assertEqual(result.returncode, 0, result.stderr)
        product = self.out / "PS-3300-7-201.pkg"
        self.assertEqual(plistlib.loads(product.read_bytes())["CFBundleVersion"], "201")
        xml = (self.root / "assembled").read_text()
        self.assertEqual(xml.count('version="201"'), 2)
        self.assertIn('start_enabled="false" start_selected="true"', xml)
        self.assertIn('start_selected="false"', xml)
        product.write_text("last good")
        (self.root / "corrupt").touch()
        result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'",
                             PS3300_PACKAGE_BUILD="201")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(product.read_text(), "last good")
        self.assertFalse(list(self.out.glob(".ps3300-installer.*")))

    def test_release_rejects_missing_local_wrong_team_or_unavailable_identities(self):
        self.installer_tools()
        app = "Developer ID Application: Example (ABCDEF1234)"
        installer = "Developer ID Installer: Example (ABCDEF1234)"
        for number, signer, package, error in (
            ("", app, installer, "PS3300_PACKAGE_BUILD"),
            ("42", "PS-3300 Local Signing", installer, "Developer ID Application"),
            ("42", app, installer.replace("1234", "4321"), "Developer ID Installer"),
            ("42", app, installer, "Missing valid identity"),
        ):
            with self.subTest(error=error):
                result = self.bundle("package_macos.sh", "echo 'ps3300 0.1.0'", release=True,
                                     PS3300_PACKAGE_BUILD=number, PS3300_SIGN_AS=signer,
                                     PS3300_INSTALLER_SIGN_AS=package)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)
                self.assertFalse((self.root / "driver-built").exists())
                self.assert_old_untouched()

    def test_signed_candidate_requires_clean_build_and_final_signatures(self):
        self.installer_tools()
        tools = self.root / "scripts"
        revision = "a1b2" * 10
        (self.root / ".git").mkdir()
        # A file outside the bundle exercises the final checkout check
        # even though calibration changes fail earlier during staging.
        readme = self.root / "README.md"
        driver = self.root / "driver/build.sh"
        driver.write_text(driver.read_text() + """
if [ "${DURING_BUILD:-}" = edit ]; then
    echo '{"pending":true}' > "$HOME/README.md"
fi
""")
        executable(tools / "git", f"""
case "$3" in
    status)
        if [ -f "$HOME/driver-built" ] && [ "${{DURING_BUILD:-}}" = error ]; then exit 2; fi
        if grep -q pending "$HOME/README.md"; then
            echo ' M README.md'
        fi ;;
    rev-parse)
        [ "$4" = "--verify" ] || exit 1
        if {{ [ "${{DURING_BUILD:-}}" = switch ] && [ ! -f "$HOME/driver-built" ]; }} ||
           {{ [ "${{DURING_BUILD:-}}" = late_switch ] && [ -f "$HOME/checked" ]; }}; then
            echo {'bacd' * 10}
        else
            echo {revision}
        fi ;;
    *) exit 1 ;;
esac
""")
        executable(tools / "security", """
echo '\"'"${PS3300_SIGN_AS}"'\"'
echo '\"'"${PS3300_INSTALLER_SIGN_AS}"'\"'
""")
        executable(tools / "codesign", """
for item do :; done
case "$*" in
    *"-R =anchor apple generic "*)
        echo "$item" >> "$HOME/checked"
        [ "${INVALID:-}" != "all" ] || exit 3 ;;
esac
""")

        def run(suffix="", **options):
            return self.bundle(
                "package_macos.sh", f"echo 'ps3300 0.1.0+g{revision}{suffix}'", release=True,
                PS3300_PACKAGE_BUILD="42",
                PS3300_SIGN_AS="Developer ID Application: Example (ABCDEF1234)",
                PS3300_INSTALLER_SIGN_AS="Developer ID Installer: Example (ABCDEF1234)",
                **options)
        product = self.out / "PS-3300-7-42-candidate.pkg"
        for trial in ({"suffix": ".dirty.123"}, {"SIGNER_OVERRIDE": "Wrong"},
                      {"ISSUER_OVERRIDE": "Local"}, {"INVALID": "all"},
                      {"DURING_BUILD": "edit"}, {"DURING_BUILD": "error"},
                      {"DURING_BUILD": "switch"}, {"DURING_BUILD": "late_switch"}):
            with self.subTest(trial=trial):
                (self.root / "driver-built").unlink(missing_ok=True)
                (self.root / "checked").unlink(missing_ok=True)
                readme.write_text("original")
                product.write_bytes(b"previous candidate")
                result = run(**trial)
                self.assertNotEqual(result.returncode, 0, result.stderr)
                if trial.get("DURING_BUILD") in ("edit", "late_switch"):
                    self.assertIn("Checkout changed during packaging", result.stderr)
                self.assertEqual(product.read_bytes(), b"previous candidate")
                self.assert_old_untouched(product)
        (self.root / "checked").unlink(missing_ok=True)
        result = run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len((self.root / "checked").read_text().splitlines()), 3)
        self.assertEqual(plistlib.loads(product.read_bytes())["CFBundleExecutable"], "ps3300")
        self.assertIn("--sign Developer ID Installer: Example (ABCDEF1234) --timestamp",
                      (self.root / "product-args").read_text())

    def test_direct_bundle_cannot_assign_a_local_build_number(self):
        result = self.bundle(DIRECT, "echo 'ps3300 0.1.0'", "57")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.old / "previous").is_file())


class DriverInstall(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.bundle = self.root / "Player's $App" / "PS3300Call.driver"
        self.dest = self.root / "HAL" / self.bundle.name
        self.dest.parent.mkdir()
        for name in ("Info.plist", "MacOS/PS3300Call", "_CodeSignature/CodeResources"):
            file = self.bundle / "Contents" / name
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text("fixture")

    def attempt(self, fault="", success=False):
        body = (SCRIPTS.parent / "driver/install-first.sh").read_text()
        body = body.replace("hal=/Library/Audio/Plug-Ins/HAL", 'hal="$PWD/HAL"')
        body = body.replace("export PATH=/usr/bin:/bin:/usr/sbin:/sbin", "export PATH=/nonexistent")
        body = body.replace("/usr/libexec/PlistBuddy", "read_key")
        self.assertIn('hal="$PWD/HAL"', body)
        self.assertIn("export PATH=/nonexistent", body)
        for forbidden in ("/Library/", "/usr/", "/bin/", "sudo"):
            self.assertNotIn(forbidden, body)
        stubs = r"""
mktemp() { /usr/bin/mktemp "$@"; }
rm() { /bin/rm "$@"; }
mkdir() { /bin/mkdir "$@"; }
rmdir() { /bin/rmdir "$@"; }
mv() {
    [ "$fault" != interrupt ] || exit 1
    [ "$fault" != move ] && /bin/mv "$@"
}
chown() { return 0; }
install() { [ "$fault" != copy ] && /bin/cp "$3" "$4" && /bin/chmod "$2" "$4"; }
read_key() {
    if [ "$fault" = wrong ]; then echo other
    elif [ "$2" = "Print :CFBundleIdentifier" ]; then echo org.ps3300.call
    else echo PS3300Call; fi
}
codesign() {
    if [ "$fault" = race ]; then mkdir "$dest"; echo saved > "$dest/keep"; fi
    [ "$fault" != signature ]
}
killall() { [ "$fault" != restart ] && [ -f "$dest/Contents/MacOS/PS3300Call" ] && echo "$*" > restarted; }
"""
        result = subprocess.run(["/bin/sh", "-c", stubs + body, "sh", str(self.bundle)],
                                cwd=self.root, env={"fault": fault, "PATH": "/nonexistent"},
                                capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        self.assertFalse(list(self.dest.parent.glob(".ps3300.*")))
        self.assertEqual((self.root / "restarted").exists(), success)
        if fault == "restart":
            self.assertIn("Driver copied. Restart the Mac", result.stderr)

    def test_restart_failure_preserves_the_validated_driver(self):
        self.attempt("restart")
        self.assertEqual((self.dest / "Contents/MacOS/PS3300Call").read_text(), "fixture")

    def test_first_install_and_repeat_leave_existing_driver_alone(self):
        self.attempt(success=True)
        self.assertEqual((self.root / "restarted").read_text(), "coreaudiod\n")
        (self.root / "restarted").unlink()
        for folder in (self.dest, self.dest / "Contents", self.dest / "Contents/MacOS", self.dest / "Contents/_CodeSignature"):
            self.assertEqual(folder.stat().st_mode & 0o777, 0o755)
        marker = self.dest / "Contents/MacOS/PS3300Call"
        self.assertEqual(marker.stat().st_mode & 0o777, 0o755)
        for name in ("Info.plist", "_CodeSignature/CodeResources"):
            self.assertEqual((self.dest / "Contents" / name).stat().st_mode & 0o777, 0o644)
        marker.write_text("newer")
        self.attempt()
        self.assertEqual(marker.read_text(), "newer")

    def test_rejects_incomplete_or_linked_source_and_failed_stage(self):
        for fault in ("wrong", "copy", "signature", "move", "interrupt"):
            with self.subTest(fault=fault):
                self.attempt(fault)
                self.assertFalse(self.dest.exists())
        info = self.bundle / "Contents/Info.plist"
        info.unlink()
        self.attempt()
        info.symlink_to(self.bundle / "Contents/MacOS/PS3300Call")
        self.attempt()

    def test_racing_install_and_dangling_destination_are_preserved(self):
        self.dest.symlink_to(self.root / "missing")
        self.attempt()
        self.assertTrue(self.dest.is_symlink())
        self.dest.unlink()
        self.attempt("race")
        self.assertEqual((self.dest / "keep").read_text(), "saved\n")
        self.assertFalse((self.dest / "Contents").exists())


if __name__ == "__main__":
    unittest.main()
