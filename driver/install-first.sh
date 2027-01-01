# Embedded by the app and driver/build.sh. Run only with a trusted bundle.
set -eu
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
umask 022
fail() { echo "PS-3300 Call: $*" >&2; exit 1; }
hal=/Library/Audio/Plug-Ins/HAL
dest="$hal/PS3300Call.driver"
[ -d "$hal" ] && [ ! -L "$hal" ] || fail "Check the HAL folder."
[ ! -e "$dest" ] && [ ! -L "$dest" ] || fail "Already present. Use Customize in a newer numbered installer."
case "$1" in /*/PS3300Call.driver) ;; *) fail "Expected an absolute driver path." ;; esac
src="$1/Contents"
for dir in "$1" "$src" "$src/MacOS" "$src/_CodeSignature"; do
    [ -d "$dir" ] && [ ! -L "$dir" ] || fail "Missing or linked driver directory."
done
for file in Info.plist MacOS/PS3300Call _CodeSignature/CodeResources; do
    [ -f "$src/$file" ] && [ ! -L "$src/$file" ] && [ -s "$src/$file" ] || fail "Missing or linked driver file."
done
stage=$(mktemp -d "$hal/.ps3300.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
bundle="$stage/PS3300Call.driver"
out="$bundle/Contents"
mkdir -p "$out/MacOS" "$out/_CodeSignature"
install -m 644 "$src/Info.plist" "$out/Info.plist"
install -m 644 "$src/_CodeSignature/CodeResources" "$out/_CodeSignature/CodeResources"
install -m 755 "$src/MacOS/PS3300Call" "$out/MacOS/PS3300Call"
chown -R root:wheel "$out"
[ "$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$out/Info.plist")" = org.ps3300.call ] || fail "Wrong driver."
[ "$(/usr/libexec/PlistBuddy -c "Print :CFBundleExecutable" "$out/Info.plist")" = PS3300Call ] || fail "Wrong executable."
codesign --verify --strict --all-architectures "$bundle" || fail "Driver signature check failed."
# Claim the destination exclusively, even if another install started during staging.
mkdir "$dest" || fail "Could not reserve the driver location. Check for an existing driver."
# On interruption release only our own still-empty reservation.
trap 'rmdir "$dest" 2>/dev/null || true; rm -rf "$stage"' EXIT
chown root:wheel "$dest"
mv "$out" "$dest/Contents" || fail "Could not finish installation."
trap 'rm -rf "$stage"' EXIT
killall coreaudiod || fail "Driver copied. Restart the Mac and check the Call device."
