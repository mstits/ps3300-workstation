"""Validate numbered macOS installer metadata after pkgutil --expand-full."""
import argparse
from pathlib import Path
import plistlib
import re
import subprocess
import xml.etree.ElementTree as ET


APP = "local.ps3300.workstation"
DRIVER = ("PS3300Call.driver", "org.ps3300.call")
AUDIO_SERVER_TYPE = "443ABAB8-E7B3-491A-B985-BEB9187030DB"  # kAudioServerPlugInTypeUUID
CALL_FACTORY = "13F021A1-6ADC-407A-8845-6C145DC8957D"
PARTS = {
    "app": (APP + ".app", "/Applications", [
        ("PS-3300.app", APP),
        ("PS-3300.app/Contents/Resources/" + DRIVER[0], DRIVER[1]),
    ]),
    "driver": ("local.ps3300.call-driver", "/Library/Audio/Plug-Ins/HAL", [DRIVER]),
}


def require(condition, label):
    if not condition:
        raise SystemExit(f"Invalid numbered installer metadata ({label})")


def check_bundles(node, expected, number, prefix, label):
    # Receipts use ./ paths and Distribution has plain relative paths.
    actual = [(b.get("path"), b.get("id"), b.get("CFBundleVersion")) for b in node.findall("bundle")]
    require(sorted((prefix + path, key, number) for path, key in expected) ==
            sorted(actual, key=lambda row: row[0] or ""), label)


def os_version(value, label):
    require(re.fullmatch(r"[1-9][0-9]*(?:\.[0-9]+){0,2}", value), label)
    parts = tuple(map(int, value.split(".")))
    return parts + (0,) * (3 - len(parts))


def check_platform(binary, hosts, minimum, app):
    # Inspect the packaged native binary, even when Finder uses a shell launcher.
    require(binary.is_file() and not binary.is_symlink(), f"{binary} native executable")
    slices = subprocess.check_output(["lipo", "-archs", binary], text=True).split()
    require(hosts <= set(slices) and (not app or len(slices) == len(hosts)), f"{binary} architectures")
    targets = []
    for arch in sorted(hosts):
        label = f"{binary} {arch} deployment target"
        headers = subprocess.check_output(["otool", "-arch", arch, "-l", binary], text=True)
        # LC_BUILD_VERSION platform 1 is macOS. A different Apple platform
        # can have the same CPU and minimum version.
        fields = [line.split() for line in headers.splitlines() if line.strip()]
        require(fields.count(["cmd", "LC_BUILD_VERSION"]) == 1
                and [f for f in fields if f[0] == "platform"] == [["platform", "1"]], label)
        versions = [f for f in fields if f[0] == "minos"]
        require(len(versions) == 1 and len(versions[0]) == 2, label)
        targets.append(os_version(versions[0][1], label))
    # The app sets the advertised floor. Call can support older systems.
    require(max(targets) == minimum if app else max(targets) <= minimum, f"{binary} minimum macOS")


def check(root, number, commit):
    require(re.fullmatch(r"[1-9][0-9]{0,3}", number), "build number")
    if commit is not None:
        require(re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", commit), "Git commit")

    dist = ET.parse(root / "Distribution").getroot()
    require(dist.tag == "installer-gui-script" and len(dist.findall("choices-outline")) == 1
            and [line.get("choice") for line in dist.findall("choices-outline/line")] == list(PARTS)
            and not dist.findall("choices-outline/line/*")
            and len(dist.findall("choice")) == 2 and len(dist.findall("pkg-ref")) == 4, "installer outline")
    options = dist.findall("options")
    require(len(options) == 1 and options[0].get("customize") == "allow", "Customize must be available")
    architectures = options[0].get("hostArchitectures", "").split(",")
    hosts = set(architectures)
    require(hosts <= {"arm64", "x86_64"} and len(hosts) == len(architectures), "host architectures")
    versions = dist.findall("volume-check/allowed-os-versions/os-version")
    require(len(dist.findall("volume-check")) == 1 and len(dist.findall("volume-check/allowed-os-versions")) == 1
            and len(versions) == 1 and set(versions[0].attrib) == {"min"}, "macOS version range")
    minimum = os_version(versions[0].get("min"), "minimum macOS")
    # The upgrade guard and the Call restart both refer to the startup volume.
    domains = dist.findall("domains")
    require(len(domains) == 1 and domains[0].get("enable_localSystem") == "true"
            and domains[0].get("enable_anywhere") == "false"
            and domains[0].get("enable_currentUserHome") == "false", "startup volume only")
    for part, (receipt, location, bundles) in PARTS.items():
        selected, enabled = ("true", "false") if part == "app" else ("false", "true")
        choice = dist.find(f"choice[@id='{part}']")
        require(choice is not None and choice.get("start_selected") == selected
                and choice.get("start_enabled", "true") == enabled
                and choice.get("start_visible", "true") == "true"
                and not {"selected", "enabled", "visible"}.intersection(choice.attrib)
                and len(choice) == 1 and choice[0].tag == "pkg-ref"
                and choice[0].attrib == {"id": receipt} and not (choice[0].text or "").strip()
                and len(choice[0]) == 0, f"{part} choice")

        # productbuild emits a versioned file reference and a separate bundle list.
        refs = dist.findall(f"pkg-ref[@id='{receipt}']")
        files = [(r.get("version"), (r.text or "").strip()) for r in refs if r.get("version") or (r.text or "").strip()]
        versions = dist.findall(f"pkg-ref[@id='{receipt}']/bundle-version")
        require(len(refs) == 2 and all("active" not in r.attrib for r in refs)
                and files == [(number, f"#{part}.pkg")] and len(versions) == 1,
                f"{part} distribution references")
        check_bundles(versions[0], bundles, number, "", f"{part} distribution bundles")

        component = root / f"{part}.pkg"
        info = ET.parse(component / "PackageInfo").getroot()
        require(info.tag == "pkg-info" and info.get("identifier") == receipt and info.get("version") == number
                and info.get("install-location") == location and info.get("relocatable") == "false", f"{part} receipt")
        check_bundles(info, bundles, number, "./", f"{part} receipt bundles")
        # Each upgrade checks the identity and version of the top-level bundle.
        # The embedded driver travels with the app.
        for tag in ("bundle-version", "upgrade-bundle", "strict-identifier"):
            require(len(info.findall(tag)) == 1
                    and [b.get("id") for b in info.findall(f"{tag}/bundle")] == [bundles[0][1]],
                    f"{part} {tag} reference")
        for path, identifier in bundles:
            contents = component / "Payload" / path / "Contents"
            data = plistlib.loads((contents / "Info.plist").read_bytes())
            require(isinstance(data, dict) and data.get("CFBundleIdentifier") == identifier
                    and data.get("CFBundleVersion") == number, path)
            # Local apps launch through the logging wrapper. Distribution apps
            # launch the native executable directly. Both need capture consent.
            binaries = contents / "MacOS"
            if identifier == APP:
                purpose = data.get("NSMicrophoneUsageDescription")
                require(isinstance(purpose, str) and purpose.strip(), "NSMicrophoneUsageDescription")
                entry = "PS-3300" if (binaries / "PS-3300").exists() else "ps3300"
            else:
                entry = "PS3300Call"
                # selftest.c loads the symbol by name. HAL first resolves it
                # through the audio server type and the driver's factory UUID.
                types = data.get("CFPlugInTypes")
                factories = data.get("CFPlugInFactories")
                require(isinstance(types, dict) and types.get(AUDIO_SERVER_TYPE) == [CALL_FACTORY]
                        and isinstance(factories, dict) and factories.get(CALL_FACTORY) == "PS3300Call_Create",
                        f"{path} Call driver registration")
            require(data.get("CFBundleExecutable") == entry and (binaries / entry).is_file()
                    and not (binaries / entry).is_symlink(), f"{path} CFBundleExecutable")
            check_platform(binaries / ("ps3300" if identifier == APP else entry), hosts, minimum, identifier == APP)
            if identifier == APP and commit is not None:
                version = data.get("CFBundleShortVersionString")
                require(isinstance(version, str) and version and data.get("PS3300Dirty") is False
                        and data.get("PS3300Commit") == commit
                        and data.get("PS3300SourceVersion") == f"{version}+g{commit}", "release source")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("expanded", type=Path)
    parser.add_argument("build")
    parser.add_argument("commit", nargs="?", help="Require this clean Git revision for distribution")
    args = parser.parse_args()
    try:
        check(args.expanded, args.build, args.commit)
    except (OSError, ValueError, subprocess.CalledProcessError, ET.ParseError, plistlib.InvalidFileException) as error:
        parser.error(str(error))
