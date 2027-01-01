#!/bin/sh
# Make the installer, PS-3300-<version>.pkg, from the release build. Uses only what macOS and the
# Xcode command line tools ship, and never sudo: it makes the file and installs nothing.
#
#   Use the path-remapped release command in docs/development.md before packaging.
#   scripts/package_macos.sh [--release] [BINARY] [OUT_DIR]
#
# BINARY defaults to target/release/ps3300, and OUT_DIR to target/installer.
#
# The installer puts PS-3300.app in /Applications, with the presets inside it. A box in its
# Customize step, off until ticked, adds the PS-3300 Call audio driver, which Zoom or Meet picks
# as a microphone; installing that restarts the Mac's audio server, so sound stops for a moment.
#
# Default packages stay local. --release prepares a signed candidate for notarization.
# See docs/development.md for the identity and build number requirements.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
fail() { echo "$*" >&2; exit 1; }
release=no
if [ "${1:-}" = --release ]; then release=yes; shift; fi
[ "$#" -le 2 ] || fail "Usage: $0 [--release] [BINARY] [OUT_DIR]"
case "${PS3300_PACKAGE_BUILD:-}" in
    '') [ "$release" = no ] || fail "--release needs PS3300_PACKAGE_BUILD (1 to 9999)" ;;
    *[!0-9]*|0*|?????*) fail "Invalid PS3300_PACKAGE_BUILD (1 to 9999)" ;;
esac
if [ "$release" = yes ]; then
    # No local identity fallback. Check the team again on the signed payloads.
    case "${PS3300_SIGN_AS:-}" in
        "Developer ID Application: "*) ;;
        *) fail "--release needs PS3300_SIGN_AS naming a Developer ID Application identity" ;;
    esac
    team="${PS3300_SIGN_AS##*(}"
    team="${team%)}"
    case "$team" in
        *[!A-Z0-9]*) fail "Invalid Developer ID team" ;;
        ??????????) ;;
        *) fail "Invalid Developer ID team" ;;
    esac
    case "${PS3300_INSTALLER_SIGN_AS:-}" in
        "Developer ID Installer: "*" ($team)") ;;
        *) fail "--release needs PS3300_INSTALLER_SIGN_AS naming a Developer ID Installer identity for team $team" ;;
    esac
    identities="$(security find-identity -v -p basic)" || fail "Cannot inspect signing identities"
    for identity in "$PS3300_SIGN_AS" "$PS3300_INSTALLER_SIGN_AS"; do
        printf '%s\n' "$identities" | grep -Fq "\"$identity\"" || fail "Missing valid identity: $identity"
    done
    [ -e "$root/.git" ] || fail "--release requires a Git checkout"
    revision="$(git -C "$root" rev-parse --verify HEAD)" || fail "Cannot inspect the release revision"
    changes="$(git -C "$root" status --porcelain --untracked-files=normal)"
    [ -z "$changes" ] || fail "--release requires a clean checkout"
fi
source_bin="${1:-$root/target/release/ps3300}"
[ -f "$source_bin" ] && [ -x "$source_bin" ] || fail "Missing executable at $source_bin. See the release build in docs/development.md."
out="${2:-$root/target/installer}"
work="$(mktemp -d "${TMPDIR:-/tmp}/ps3300-package.XXXXXX")"
stage=""
cleanup() {
    rm -rf "$work"
    if [ -n "$stage" ]; then rm -rf "$stage"; fi
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
# A concurrent build can replace the original at any time. Inspect, probe
# and bundle the same private copy, including when the source is a symlink.
bin="$work/ps3300"
cp "$source_bin" "$bin"
# Do not let a concurrent local build replace either driver copy mid-package.
export PS3300_PACKAGE_STAGE="$work" PS3300_PACKAGE_RELEASE="$release"
architectures="$(lipo -archs "$bin")" || fail "Could not inspect architectures"
case "$architectures" in
    arm64|x86_64|"arm64 x86_64"|"x86_64 arm64") ;;
    *) fail "Unexpected architectures: $architectures" ;;
esac
arch="$(printf '%s' "$architectures" | tr ' ' ',')"
otool -arch all -l "$bin" > "$work/headers" || fail "Could not inspect deployment target"
# Distribution has one OS floor. Require a deployment target for each slice.
min_os="$(awk -v arch="$arch" '
    $NF == "LC_BUILD_VERSION" { v = 1 }
    v && $1 == "minos" {
        if ($2 !~ /^[0-9]+([.][0-9]+)?([.][0-9]+)?$/) exit 1
        count++; v = 0
        split($2, n, ".")
        value = (n[1]*1000 + n[2])*1000 + n[3]
        if (value > highest) { highest = value; version = $2 }
    }
    END { if (count != split(arch, slices, ",") || !highest) exit 1; print version }
' "$work/headers")" || fail "Missing or invalid deployment target"

# Inspect the input before building any payload. A pipeline would lose a
# strings failure, including a partial read that happens to look clean.
LC_ALL=C strings -a "$bin" > "$work/binary.strings" ||
    { echo "Could not inspect the binary for private build paths" >&2; exit 1; }
[ -s "$work/binary.strings" ] || { echo "Empty binary inspection" >&2; exit 1; }
# strings can omit bytes in the executable. Scan both inputs and accept only
# grep's no-match status (1). An inspection error must stop packaging too.
if LC_ALL=C grep -a -q -F -e '/Users/' -e '/private/tmp' -- "$bin" "$work/binary.strings"; then
    echo "Private build path. Rebuild with --remap-path-prefix for the home and checkout." >&2
    exit 1
elif [ "$?" -ne 1 ]; then
    echo "Could not inspect the binary for private build paths" >&2
    exit 1
fi

# The audio driver first: the app carries a copy, for the install command in its Settings.
"$root/driver/build.sh" > "$work/driver.log" 2>&1 || { cat "$work/driver.log" >&2; exit 1; }

# The app. macOS is told not to look for an older copy to replace: it would find a copy made in a
# checkout and install over that one, leaving /Applications empty.
mkdir -p "$work/app" "$work/app-scripts"
cat > "$work/app-scripts/preinstall" <<'PRE'
#!/bin/sh
set -eu
stop() {
    echo "Cannot confirm PS-3300 Workstation is closed. Save your work, quit the app and try again." >&2
    exit 1
}
# This package targets only the startup volume. Never inspect another copy.
[ "${3:-}" = / ] || stop
app="/Applications/PS-3300.app"
[ ! -L "$app" ] || stop
[ -e "$app" ] || exit 0
# Both components hold each executable open to prove lsof saw a reader.
# Serialize those probes on the app directory so our readers cannot
# block one another. Descriptor mode creates no files. Closing the shell
# releases the lock. Older systems without lockf retain all holder checks.
[ -d "$app" ] || stop
if [ -x /usr/bin/lockf ]; then
    exec 8<"$app"
    # Command-only lockf rejects descriptor syntax with EX_USAGE before
    # taking a lock. Only that case may use the same checks as no lockf.
    /usr/bin/lockf -s -t 10 8 || [ "$?" -eq 64 ] || stop
fi
for dir in "$app" "$app/Contents" "$app/Contents/MacOS"; do
    [ -d "$dir" ] && [ ! -L "$dir" ] || stop
done
require_idle() {
    [ -f "$1" ] && [ -x "$1" ] && [ ! -L "$1" ] || stop
    # As in the local updater, a known reader distinguishes a successful
    # scan from a failed inspection. Reject other holders and warnings.
    exec 9<"$1"
    # Close it in the substitution shell itself. A temporary redirection
    # on the command leaves a saved copy open in macOS sh.
    holders="$(exec 9<&-; /usr/sbin/lsof -t +w "$1" 2>&1)" || stop
    exec 9<&-
    [ "$holders" = "$$" ] || stop
}
launcher="$app/Contents/MacOS/PS-3300"
if [ -e "$launcher" ] || [ -L "$launcher" ]; then
    require_idle "$launcher"
fi
require_idle "$app/Contents/MacOS/ps3300"
PRE
chmod 755 "$work/app-scripts/preinstall"
"$root/scripts/bundle_macos.sh" "$bin" "$work/app"
version="$(plutil -extract CFBundleShortVersionString raw -o - "$work/app/PS-3300.app/Contents/Info.plist")"
[ -d "$work/app/PS-3300.app/Contents/Resources/presets" ] || { echo "the app has no presets in it" >&2; exit 1; }
for name in LICENSE THIRD-PARTY-NOTICES; do
    [ -s "$work/app/PS-3300.app/Contents/Resources/$name" ] || fail "The app has no $name in it"
done
receipt="${PS3300_PACKAGE_BUILD:-$version}"
chmod -R u=rwX,go=rX "$work/app"
pkgbuild --analyze --root "$work/app" "$work/app.plist" > /dev/null
plutil -replace 0.BundleIsRelocatable -bool NO "$work/app.plist"
plutil -replace 0.BundleHasStrictIdentifier -bool YES "$work/app.plist"
pkgbuild --root "$work/app" --component-plist "$work/app.plist" --scripts "$work/app-scripts" \
    --install-location /Applications \
    --identifier local.ps3300.workstation.app --version "$receipt" "$work/app.pkg" > /dev/null

# The driver's own package, with the restart that makes the audio server load it.
mkdir -p "$work/driver" "$work/driver-scripts"
# An administrator can select Call without the app. Check the installed
# workstation before replacing the driver that will restart Core Audio.
cp "$work/app-scripts/preinstall" "$work/driver-scripts/preinstall"
ditto "$work/built-driver/PS3300Call.driver" "$work/driver/PS3300Call.driver"
cat > "$work/driver-scripts/postinstall" <<'POST'
#!/bin/sh
# Only the startup volume uses this Mac's running audio server.
case "${3:-}" in
    /) ;;
    '') echo "PS-3300 Call received no install volume. Core Audio was left alone." >&2; exit 1 ;;
    *) exit 0 ;;
esac
# A stopped server loads the driver at its next start. If the restart request
# failed and the server is still present, do not silently claim success.
if ! /usr/bin/killall coreaudiod; then
    status=0
    /usr/bin/pgrep -x coreaudiod >/dev/null || status=$?
    [ "$status" -eq 1 ] && exit 0
    echo "PS-3300 Call could not restart Core Audio. Restart the Mac and check the Call device in Audio settings." >&2
    exit 1
fi
exit 0
POST
chmod -R u=rwX,go=rX "$work/driver"
chmod 755 "$work/driver-scripts/preinstall" "$work/driver-scripts/postinstall"
pkgbuild --analyze --root "$work/driver" "$work/driver.plist" > /dev/null
plutil -replace 0.BundleIsRelocatable -bool NO "$work/driver.plist"
# pkgbuild can omit this for drivers. A matching filename alone cannot identify Call.
plutil -replace 0.BundleHasStrictIdentifier -bool YES "$work/driver.plist"
pkgbuild --root "$work/driver" --component-plist "$work/driver.plist" --scripts "$work/driver-scripts" \
    --install-location "/Library/Audio/Plug-Ins/HAL" \
    --identifier local.ps3300.call-driver --version "$receipt" "$work/driver.pkg" > /dev/null

# Check the modes actually recorded for the user who will open each payload.
# An empty listing or a failed inspection must stop the distribution build.
for component in app driver; do
    expanded="$work/$component-expanded"
    pkgutil --expand "$work/$component.pkg" "$expanded"
    lsbom -p m "$expanded/Bom" > "$work/$component.modes"
    if ! awk '
        !/^(40755|100644|100755)$/ { bad = 1 }
        END { exit (NR == 0 || bad) }
    ' "$work/$component.modes"; then
        echo "$component.pkg contains unexpected payload permissions or no entries" >&2
        exit 1
    fi
done

mkdir -p "$work/resources"
cat > "$work/resources/welcome.txt" <<'TEXT'
This installs PS-3300 Workstation: the window, its presets and its MCP server for the Korg PS-3300 FS.

Before upgrading, save your work, quit PS-3300 Workstation and stop any MCP server running from the app. Keep them closed until installation finishes.

For sound, connect the PS-3300 FS by USB and listen through its audio output.
Without the instrument, you can explore the panel and edit patches offline.

To use it on a call in Zoom or Meet, click Customize in a later step and tick "PS-3300 Call audio driver". Installing that stops all sound on this Mac for a moment, so leave any call first. You can run this installer again to add it later.
TEXT

cat > "$work/distribution.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
    <title>PS-3300 Workstation</title>
    <welcome file="welcome.txt" mime-type="text/plain"/>
    <options customize="allow" require-scripts="false" hostArchitectures="$arch"/>
    <domains enable_localSystem="true" enable_anywhere="false" enable_currentUserHome="false"/>
    <volume-check>
        <allowed-os-versions><os-version min="$min_os"/></allowed-os-versions>
    </volume-check>
    <choices-outline>
        <line choice="app"/>
        <line choice="driver"/>
    </choices-outline>
    <choice id="app" title="PS-3300 Workstation" description="The app, in Applications, with its presets." start_enabled="false" start_selected="true">
        <pkg-ref id="local.ps3300.workstation.app"/>
    </choice>
    <choice id="driver" title="PS-3300 Call audio driver" description="A microphone named PS-3300 Call that Zoom, Meet and others can pick, carrying the synth and your voice. Installing it stops all sound on this Mac for a moment." start_selected="false">
        <pkg-ref id="local.ps3300.call-driver"/>
    </choice>
    <pkg-ref id="local.ps3300.workstation.app" version="$receipt">app.pkg</pkg-ref>
    <pkg-ref id="local.ps3300.call-driver" version="$receipt">driver.pkg</pkg-ref>
</installer-gui-script>
XML
mkdir -p "$out"
stage="$(mktemp -d "$out/.ps3300-installer.XXXXXX")"
name="PS-3300-$version${PS3300_PACKAGE_BUILD:+-$PS3300_PACKAGE_BUILD}"
set -- --distribution "$work/distribution.xml" --package-path "$work" --resources "$work/resources"
if [ "$release" = yes ]; then
    name="$name-candidate"
    set -- "$@" --sign "$PS3300_INSTALLER_SIGN_AS" --timestamp
fi
pkg="$stage/$name.pkg"
productbuild "$@" "$pkg" > /dev/null
# Verify the actual assembled bytes before replacing an earlier installer.
pkgutil --expand-full "$pkg" "$work/product"
app="$work/product/app.pkg/Payload/PS-3300.app"
driver="$work/product/driver.pkg/Payload/PS3300Call.driver"
diff -r "$work/app" "$work/product/app.pkg/Payload"
diff -r "$work/driver" "$work/product/driver.pkg/Payload"
diff -r "$app/Contents/Resources/PS3300Call.driver" "$driver"
# A byte match also accepts 0644 executables. Verify each final payload and
# the root:wheel permissions Installer will apply from its bill of materials.
for part in app driver; do
    lsbom -p fmug "$work/product/$part.pkg/Bom" > "$work/$part.files" ||
        fail "Could not inspect $part.pkg permissions"
done
check_executable() {
    executable="$work/product/$1.pkg/Payload/$2"
    [ ! -L "$executable" ] && [ -f "$executable" ] && [ -s "$executable" ] &&
        [ "$(stat -f %OLp "$executable")" = 755 ] &&
        awk -F '\t' -v path="./$2" '
            $1 == path {
                seen++
                if (NF != 4 || $2 != "100755" || $3 != "0" || $4 != "0") bad = 1
            }
            END { exit (seen != 1 || bad) }
        ' "$work/$1.files" || fail "$1.pkg has a missing or unsafe executable: $2"
}
check_executable app PS-3300.app/Contents/MacOS/ps3300
if [ "$release" = no ]; then
    check_executable app PS-3300.app/Contents/MacOS/PS-3300
fi
check_executable app PS-3300.app/Contents/Resources/PS3300Call.driver/Contents/MacOS/PS3300Call
check_executable driver PS3300Call.driver/Contents/MacOS/PS3300Call
# Only an explicit driver install can run the reviewed audio restart script.
app_scripts="$work/product/app.pkg/Scripts"
[ ! -L "$app_scripts" ] && [ ! -L "$app_scripts/preinstall" ] &&
    [ -f "$app_scripts/preinstall" ] && [ "$(stat -f %OLp "$app_scripts/preinstall")" = 755 ] &&
    diff -r "$work/app-scripts" "$app_scripts" ||
    fail "Missing or unexpected app installer scripts"
scripts="$work/product/driver.pkg/Scripts"
[ ! -L "$scripts" ] && [ ! -L "$scripts/preinstall" ] &&
    [ -f "$scripts/preinstall" ] && [ "$(stat -f %OLp "$scripts/preinstall")" = 755 ] &&
    cmp -s "$app_scripts/preinstall" "$scripts/preinstall" &&
    [ ! -L "$scripts/postinstall" ] &&
    [ -f "$scripts/postinstall" ] && [ "$(stat -f %OLp "$scripts/postinstall")" = 755 ] &&
    diff -r "$work/driver-scripts" "$scripts" ||
    fail "Missing or unexpected Call driver installer scripts"
# Installer follows PackageInfo. A copied script without a trigger never runs.
app_ok=$(xmllint --nonet --xpath 'boolean(/pkg-info[count(scripts) = 1 and count(scripts/*) = 1 and scripts/preinstall/@file = "./preinstall"])' "$work/product/app.pkg/PackageInfo") ||
    fail "Could not inspect app installer metadata"
driver_ok=$(xmllint --nonet --xpath 'boolean(/pkg-info[count(scripts) = 1 and count(scripts/*) = 2 and scripts/preinstall/@file = "./preinstall" and scripts/postinstall/@file = "./postinstall"])' "$work/product/driver.pkg/PackageInfo") ||
    fail "Could not inspect Call driver installer metadata"
[ "$app_ok" = true ] && [ "$driver_ok" = true ] ||
    fail "Unexpected app or Call driver installer script trigger"
# Byte-identical copies can share a stale build. Check what Installer will
# actually select and where it will put each component before replacing a package.
if [ -n "${PS3300_PACKAGE_BUILD:-}" ]; then
    set -- "$work/product" "$receipt"
    if [ "$release" = yes ]; then
        set -- "$@" "$revision"
    fi
    python3 -IB "$root/scripts/check_numbered_macos.py" "$@"
fi
if [ "$release" = yes ]; then
    requirement="anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$team\""
    for item in "$app" "$app/Contents/Resources/PS3300Call.driver" "$driver"; do
        codesign --verify --strict --deep --all-architectures -R "=$requirement" "$item"
    done
    LC_ALL=C pkgutil --check-signature "$pkg" > "$work/signature"
    awk '
        { sub(/^[[:space:]]+/, "") }
        $0 == "1. " ENVIRON["PS3300_INSTALLER_SIGN_AS"] { leaf = 1 }
        /^2[.] Developer ID Certification Authority( |$)/ { issuer = 1 }
        /^3[.] Apple Root CA( |$)/ { root = 1 }
        END { exit !(leaf && issuer && root) }
    ' "$work/signature" || fail "Unexpected installer signer or certificate chain"
    # Resources and the driver came from the checkout after the first check.
    # Recheck tracked inputs even if this build staged its output inside the tree.
    changes="$(git -C "$root" status --porcelain --untracked-files=no)" ||
        fail "Cannot recheck release inputs"
    current="$(git -C "$root" rev-parse --verify HEAD)" || fail "Cannot recheck release revision"
    [ -z "$changes" ] && [ "$current" = "$revision" ] ||
        fail "Checkout changed during packaging. Rebuild from a clean checkout."
    echo "Signed candidate only. Notarization, stapling and installation checks remain." >&2
else
    echo "Local installer only. No Developer ID installer signature." >&2
fi
chmod 644 "$pkg"
[ ! -d "$out/$name.pkg" ] || fail "Output is a directory"
python3 -IB "$root/scripts/promote_macos.py" package "$pkg" "$out/$name.pkg"
echo "made $out/$name.pkg (for $arch, macOS $min_os and later)" >&2
