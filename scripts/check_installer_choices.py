"""Inspect Customize choices on this Mac for a trusted, numbered PS-3300 package."""
import argparse
import hashlib
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
from urllib.parse import unquote, urlsplit
from xml.parsers.expat import ExpatError


def require(ok, why):
    if not ok:
        raise ValueError(why)


def defaults(rows, package):
    require(isinstance(rows, list) and len(rows) == 1 and isinstance(rows[0], dict),
            "expected one root choice")
    root = rows[0]
    children = root.get("childItems")
    require(root.get("choiceIsVisible") is True and root.get("choiceIsEnabled") is True
            and root.get("pathsOfActivePackagesInChoice") == []
            and isinstance(children, list) and len(children) == 2, "expected app and Call choices")
    for name, row in zip(("app", "driver"), children):
        require(isinstance(row, dict) and row.get("choiceIdentifier") == name
                and row.get("childItems") == [] and row.get("choiceIsVisible") is True
                and row.get("choiceIsEnabled") is (name == "driver")
                and type(row.get("choiceIsSelected")) is int
                and row["choiceIsSelected"] == int(name == "app"), f"unexpected {name} default")
        paths = row.get("pathsOfActivePackagesInChoice")
        require(isinstance(paths, list) and len(paths) == 1 and isinstance(paths[0], str)
                and type(row.get("choiceSizeInKilobytes")) is int and row["choiceSizeInKilobytes"] > 0,
                f"missing active {name} payload")
        ref = urlsplit(paths[0])
        require(ref.scheme == "file" and ref.netloc in ("", "localhost") and not ref.query
                and unquote(ref.path) == str(package) and ref.fragment == name + ".pkg",
                f"wrong {name} package reference")


def selections(rows, driver, label):
    expected = {(name, attr): value for name, selected in (("app", 1), ("driver", driver))
                for attr, value in (("visible", True), ("enabled", name == "driver"), ("selected", selected))}
    require(isinstance(rows, list), f"{label} returned no choice list")
    for row in rows:
        require(isinstance(row, dict) and isinstance(row.get("choiceIdentifier"), str)
                and isinstance(row.get("choiceAttribute"), str), f"invalid {label} choice")
        key = row["choiceIdentifier"], row["choiceAttribute"]
        require(key in expected, f"unexpected or duplicate {label} choice {key}")
        want = expected.pop(key)
        got = row.get("attributeSetting")
        require(type(got) is type(want) and got == want, f"{label} expected {key} = {want}, got {got}")
    require(not expected, f"missing {label} choices {list(expected)}")


def inspect(source, sha256):
    require(sys.platform == "darwin" and os.geteuid() != 0, "run on macOS without sudo")
    require(re.fullmatch(r"PS-3300-[0-9]+(?:\.[0-9]+)+-[1-9][0-9]{0,3}(?:-candidate)?\.pkg", source.name)
            and not source.is_symlink() and source.is_file(), "expected a numbered PS-3300 package file")
    with tempfile.TemporaryDirectory(prefix="ps3300-choices-") as tmp:
        work = Path(tmp).resolve()
        # Only query the private copy whose bytes we checked, even if another build replaces source.
        package = work / source.name
        digest = hashlib.sha256()
        with source.open("rb") as src, package.open("xb") as dst:
            for chunk in iter(lambda: src.read(1024 * 1024), b""):
                digest.update(chunk)
                dst.write(chunk)
        require(digest.hexdigest() == sha256.lower(), "SHA-256 differs from the reviewed package")
        env = dict(HOME=str(work), TMPDIR=str(work), PATH="/usr/bin:/bin:/usr/sbin:/sbin", LC_ALL="C")

        def query(changes=None):
            if changes is None:
                flags = ["-showChoicesXML"]
            else:
                edits = work / "changes.plist"
                edits.write_bytes(plistlib.dumps([
                    dict(choiceIdentifier="driver", choiceAttribute="selected", attributeSetting=v)
                    for v in changes]))
                flags = ["-showChoicesAfterApplyingChangesXML", str(edits)]
            result = subprocess.run(["/usr/sbin/installer", *flags, "-pkg", str(package), "-target", "/"],
                                    check=True, stdout=subprocess.PIPE, cwd=work, env=env, timeout=60)
            return plistlib.loads(result.stdout)

        defaults(query(), package)
        for label, changes, driver in (("unchanged", [], 0), ("app only", [0], 0),
                                       ("add Call", [1], 1), ("remove selection", [1, 0], 0)):
            selections(query(changes), driver, label)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--sha256", required=True, help="expected digest of your already reviewed local build")
    args = parser.parse_args()
    try:
        inspect(args.package, args.sha256)
    except (ValueError, OSError, subprocess.SubprocessError, plistlib.InvalidFileException, ExpatError) as e:
        parser.error(str(e))
    print(f"{args.package.name} passed. App locked on. Call starts off, can be selected and cleared. Nothing installed.")
