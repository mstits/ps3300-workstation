#!/bin/sh
# Make PS-3300.app from the release build, so the workstation opens from Finder, the Dock or
# Launchpad like any other app. Uses only what macOS ships: no network and no installed tools.
#
#   cargo build --release
#   scripts/bundle_macos.sh [BINARY] [OUT_DIR]
#
# BINARY defaults to target/release/ps3300, and OUT_DIR to the folder the binary is in. The app
# runs a copy of the binary with no flags: the window, with its MCP server on port 3300.
#
# An app opened from Finder has no terminal, so the app's launcher appends everything the
# workstation writes to ~/Library/Application Support/ps3300/logs/ps3300.log, in the data folder
# the workstation keeps all its files in. Past 10 MB the log moves to ps3300.log.1.
#
# Opened where it is made, the app finds this checkout's presets folder, as the binary does. Moved
# out of the checkout, it uses the presets inside it: it copies them to the data folder, where you
# can change them. scripts/package_macos.sh makes an installer from this app.
set -eu

# The bundle id macOS knows the app by. Change it if you sign the app and share it.
bundle_id="local.ps3300.workstation"

root="$(cd "$(dirname "$0")/.." && pwd)"
[ "$#" -le 2 ] || { echo "Only the local update script assigns a build number." >&2; exit 1; }
bin="${1:-$root/target/release/ps3300}"
[ -x "$bin" ] || { echo "no binary at $bin: run cargo build --release first" >&2; exit 1; }
out="${2:-$(dirname "$bin")}"
# A pipe to awk would hide a failed probe even if it printed a plausible version.
reported="$("$bin" --version)" || { echo "$bin --version failed" >&2; exit 1; }
# Clap prints the binary name and Cargo version, including any development suffix.
version="$(printf '%s\n' "$reported" | LC_ALL=C awk '
    /^ps3300 [0-9]+[.][0-9]+[.][0-9]+(-[a-zA-Z0-9-]+([.][a-zA-Z0-9-]+)*)?([+][a-zA-Z0-9-]+([.][a-zA-Z0-9-]+)*)?$/ { version = $2 }
    END {
        if (NR != 1 || version == "") exit 1
        print version
    }
')" || { echo "Unexpected output from $bin --version" >&2; exit 1; }
# Read the revision embedded at compilation. The source checkout can move
# between compile and packaging, and an export may have no Git directory.
source_version="$version"
revision=unknown
dirty_key=""
case "$source_version" in
    *+g*)
        identity="${source_version##*+g}"
        printf '%s\n' "$identity" | LC_ALL=C grep -Eq '^([a-f0-9]{40}|[a-f0-9]{64})(\.dirty\.[0-9]+)?$' ||
            { echo "Invalid source revision in --version" >&2; exit 1; }
        revision="${identity%%.*}"
        version="${source_version%+g*}"
        dirty=false
        [ "$identity" = "$revision" ] || dirty=true
        dirty_key="<key>PS3300Dirty</key><$dirty/>"
        if [ -e "$root/.git" ]; then
            current="$(git -C "$root" rev-parse --verify HEAD)"
            [ "$current" = "$revision" ] ||
                { echo "Binary --version and bundle sources differ. Rebuild before packaging." >&2; exit 1; }
        fi ;;
    *+unversioned.*) version="${source_version%+unversioned.*}" ;;
esac
build="$version"
if [ -n "${PS3300_INSTALL_BUILD:-}" ]; then
    case "$out" in
        */.ps3300-update.*) ;;
        *) echo "A local build number requires an update staging folder." >&2; exit 1 ;;
    esac
    case "$PS3300_INSTALL_BUILD" in
        ''|*[!0-9]*|0*|?????*) echo "Invalid local build number" >&2; exit 1 ;;
        *) build="$PS3300_INSTALL_BUILD" ;;
    esac
fi
driver="$root/target/driver/PS3300Call.driver"
launcher=PS-3300
if [ -n "${PS3300_PACKAGE_STAGE:-}" ]; then
    [ "$out" = "$PS3300_PACKAGE_STAGE/app" ] || exit 1
    driver="$PS3300_PACKAGE_STAGE/built-driver/PS3300Call.driver"
    build="${PS3300_PACKAGE_BUILD:-$version}"
    if [ "${PS3300_PACKAGE_RELEASE:-no}" = yes ]; then
        [ "$revision" != unknown ] && [ "$dirty" = false ] &&
            printf '%s\n' "$version" | grep -Eq '^[0-9]+[.][0-9]+[.][0-9]+$' ||
            { echo "A signed candidate needs a clean Git binary and numeric version." >&2; exit 1; }
        # Sign the capturing Mach-O as the main executable for hardened runtime.
        launcher=ps3300
    fi
fi
app="$out/PS-3300.app"

# Check the synthetic corpus before replacing a bundle. Keep the same explicit
# list in exported source trees so a recording beside these takes stays private.
corpus="$root/corpus/voice"
takes="README.md paired_A.wav sing1.wav sing1b.wav sing2.wav"
for name in $takes; do
    [ ! -L "$root/corpus" ] && [ ! -L "$corpus" ] && [ ! -L "$corpus/$name" ] &&
        [ -f "$corpus/$name" ] && [ -s "$corpus/$name" ] ||
        { echo "Missing, empty or linked voice corpus resource: $name" >&2; exit 1; }
done

# Use the same factory list in a checkout and a source export. Never glob
# the player's presets directory, even if Git is missing. After a deliberate
# factory update, regenerate from a clean export_factory output directory
# with LC_ALL=C shasum -a 256 -- *.json > /path/to/scripts/factory-presets.sha256
manifest="$root/scripts/factory-presets.sha256"
[ -f "$manifest" ] && [ ! -L "$manifest" ] && [ ! -L "$root/presets" ] ||
    { echo "Missing or linked factory preset resources" >&2; exit 1; }
[ -s "$manifest" ] || { echo "Empty factory preset list" >&2; exit 1; }
mkdir -p "$out"
stage="$(mktemp -d "$out/.ps3300-presets.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$stage/presets"
while read -r _ name; do
    case "$name" in
        *[!a-zA-Z0-9_.-]*) echo "Invalid factory preset name" >&2; exit 1 ;;
        *.json) ;;
        *) echo "Expected a factory preset JSON file" >&2; exit 1 ;;
    esac
    file="$root/presets/$name"
    [ -f "$file" ] && [ -s "$file" ] && [ ! -L "$file" ] ||
        { echo "Missing, empty or linked factory preset: $name" >&2; exit 1; }
    # A byte checksum does not cover extended attributes or executable
    # permissions. Create each JSON file from its data alone.
    cat "$file" > "$stage/presets/$name"
done < "$manifest"
# Verify the exact staged bytes before replacing an older app.
(cd "$stage/presets" && LC_ALL=C shasum -a 256 -- *.json) > "$stage/checksums"
cmp -s "$manifest" "$stage/checksums" ||
    { echo "Factory presets differ from scripts/factory-presets.sha256" >&2; exit 1; }

# An approved filename can still hold a personal recording. Stage only
# data bytes, then compare every staged resource to the reviewed list.
voice_manifest="$root/scripts/voice-corpus.sha256"
[ -f "$voice_manifest" ] && [ ! -L "$voice_manifest" ] ||
    { echo "Missing or linked voice corpus manifest" >&2; exit 1; }
mkdir "$stage/voice"
for name in $takes; do
    cat "$corpus/$name" > "$stage/voice/$name"
done
(cd "$stage/voice" && LC_ALL=C shasum -a 256 -- $takes) > "$stage/voice-checksums"
cmp -s "$voice_manifest" "$stage/voice-checksums" ||
    { echo "Synthetic voice resources differ from scripts/voice-corpus.sha256" >&2; exit 1; }

# Stage the measured TEMPERAMENT table and optional icon before removing
# any app. Copy data only, like the presets, and verify these exact bytes.
assets="$root/scripts/bundle-assets.sha256"
table="$root/reference/calibration/pot_law.json"
icon="$root/assets/PS-3300-Workstation.icns"
[ -f "$assets" ] && [ ! -L "$assets" ] &&
    [ ! -L "$root/reference" ] && [ ! -L "$root/reference/calibration" ] &&
    [ -f "$table" ] && [ -s "$table" ] && [ ! -L "$table" ] ||
    { echo "Missing, empty or linked calibration table or asset manifest" >&2; exit 1; }
mkdir "$stage/resources"
cat "$table" > "$stage/resources/pot_law.json"
icon_key=""
[ ! -L "$root/assets" ] && [ ! -L "$icon" ] ||
    { echo "Linked app icon" >&2; exit 1; }
if [ -e "$icon" ]; then
    [ -f "$icon" ] && [ -s "$icon" ] || { echo "Invalid app icon" >&2; exit 1; }
    cat "$icon" > "$stage/resources/PS-3300-Workstation.icns"
    icon_key="    <key>CFBundleIconFile</key><string>PS-3300-Workstation</string>"
else
    # Exports without artwork still need the first row, the table.
    head -n 1 "$assets" > "$stage/table-only"
    assets="$stage/table-only"
fi
(cd "$stage/resources" && LC_ALL=C shasum -a 256 -- pot_law.json ${icon_key:+PS-3300-Workstation.icns}) > "$stage/asset-checksums"
cmp -s "$assets" "$stage/asset-checksums" ||
    { echo "Calibration table or icon differs from scripts/bundle-assets.sha256" >&2; exit 1; }

# The licences of this project and of the crates compiled into it travel with the app.
for name in LICENSE THIRD-PARTY-NOTICES; do
    [ -f "$root/$name" ] && [ -s "$root/$name" ] && [ ! -L "$root/$name" ] ||
        { echo "Missing, empty or linked licence file: $name" >&2; exit 1; }
    cat "$root/$name" > "$stage/resources/$name"
done

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/ps3300"
mv "$stage/resources" "$app/Contents/Resources"
mv "$stage/presets" "$app/Contents/Resources/presets"
mkdir "$app/Contents/Resources/corpus"
mv "$stage/voice" "$app/Contents/Resources/corpus/voice"
if [ -d "$driver" ]; then
    ditto "$driver" "$app/Contents/Resources/PS3300Call.driver"
fi

if [ "$launcher" = PS-3300 ]; then
cat > "$app/Contents/MacOS/PS-3300" <<'LAUNCHER'
#!/bin/sh
# Older macOS versions pass a -psn_ process number, which the workstation does not take.
for arg do
    shift
    case "$arg" in
        -psn_*) ;;
        *) set -- "$@" "$arg" ;;
    esac
done
# A missing or unwritable log must never keep the workstation from opening.
# Check each directory before descending so a link cannot redirect private logs.
workstation="$(dirname "$0")/ps3300"
normal_mask="$(umask)"
umask 077
start_with_log() {
    case "${HOME:-}" in /*) ;; *) return 1 ;; esac
    # A trailing slash makes -L test the target directory rather than the link.
    dir="$HOME"
    while [ "$dir" != "${dir%/}" ]; do dir="${dir%/}"; done
    [ -n "$dir" ] && [ ! -L "$dir" ] || return 1
    for part in Library 'Application Support' ps3300 logs; do
        dir="$dir/$part"
        [ ! -L "$dir" ] || return 1
        [ -d "$dir" ] || mkdir "$dir" || return 1
    done
    log="$dir/ps3300.log"
    # Protect a backup created by an earlier build even when no rotation is due.
    for file in "$log.1" "$log"; do
        [ ! -L "$file" ] || return 1
        [ -e "$file" ] || continue
        [ -f "$file" ] && [ "$(stat -f %l "$file")" = 1 ] || return 1
        [ "$file" != "$log" ] || [ -w "$file" ] || return 1
        chmod 600 "$file" || return 1
    done
    if [ -f "$log" ] && [ "$(stat -f %z "$log")" -gt 10485760 ]; then
        mv -f "$log" "$log.1" || return 1
    fi
    # Redirect the group. If opening the file fails, the shell can still reach
    # the fallback. A successful exec replaces it, even if the app exits nonzero.
    {
        umask "$normal_mask"
        echo "--- $(date '+%Y-%m-%d %H:%M:%S') PS-3300.app opened"
        exec "$workstation" "$@"
    } >> "$log" 2>&1
}
start_with_log "$@" 2>/dev/null
umask "$normal_mask"
exec "$workstation" "$@" >/dev/null 2>&1
LAUNCHER
chmod +x "$app/Contents/MacOS/PS-3300"
fi

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>PS-3300</string>
    <key>CFBundleDisplayName</key><string>PS-3300 Workstation</string>
    <key>CFBundleIdentifier</key><string>$bundle_id</string>
    <key>CFBundleExecutable</key><string>$launcher</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>PS3300SourceVersion</key><string>$source_version</string>
    <key>PS3300Commit</key><string>$revision</string>
    $dirty_key
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>The workstation hears the synth through your audio interface, and your voice when you use a Stage mode such as Sing or Vocoder.</string>
$icon_key
</dict>
</plist>
PLIST

# macOS keeps the microphone permission by the app's signature. Unsigned, each build is a new app to
# it and hears nothing until the question is answered again. Signed with one certificate, the
# permission carries over. The program inside is signed with the app's own id, since it is the one
# that opens the microphone. Without the certificate the app is made as before.
sign_as="${PS3300_SIGN_AS-PS-3300 Local Signing}"
chmod -R u=rwX,go=rX "$app"
if [ "$launcher" = ps3300 ]; then
    cat > "$PS3300_PACKAGE_STAGE/audio.plist" <<'ENTITLEMENTS'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>com.apple.security.device.audio-input</key><true/></dict></plist>
ENTITLEMENTS
    codesign --force --sign "${PS3300_SIGN_AS:?}" --options runtime --timestamp \
        --entitlements "$PS3300_PACKAGE_STAGE/audio.plist" "$app"
    chmod -R u=rwX,go=rX "$app"
    codesign --verify --strict --deep "$app"
    signed="signed as $sign_as"
elif [ -n "$sign_as" ] && security find-identity -p codesigning | grep -qF "\"$sign_as\""; then
    codesign --force --sign "$sign_as" --identifier "$bundle_id" "$app/Contents/MacOS/ps3300"
    codesign --force --sign "$sign_as" "$app"
    # Signing can create _CodeSignature files under the caller's private umask.
    chmod -R u=rwX,go=rX "$app"
    codesign --verify --strict "$app"
    signed="signed as $sign_as"
else
    signed="not signed: macOS asks about the microphone after each build"
fi

touch "$app"
echo "made $app (version $version, $signed)" >&2
# Return the source probe to bundle_local_macos.sh for the signed copy check.
if [ -n "${PS3300_INSTALL_BUILD:-}" ]; then printf '%s\n' "$reported"; fi
