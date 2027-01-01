#!/bin/sh
# Local workstation updates keep the bundle and capturing executable's identities.
# No installation, certificate creation, trust edits or changes to macOS privacy.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
bin="${1:-$root/target/release/ps3300}"
out="${2:-$HOME/Applications/PS-3300 Local}"
sign_as="${PS3300_SIGN_AS:-PS-3300 Local Signing}"
fail() { echo "$*" >&2; exit 1; }

[ -x "$bin" ] || fail "Build ps3300 in release mode first."
[ "$sign_as" != "-" ] || fail "A persistent signing identity is required."
security find-identity -p codesigning | grep -qF "\"$sign_as\"" ||
    fail "No identity named $sign_as. Existing app left alone."
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
app="$out/PS-3300.app"
[ ! -L "$app" ] || fail "The app is a symbolic link. Choose another output directory."
stage="$(mktemp -d "$out/.ps3300-update.XXXXXX")"
backup=""
lock=""
# Darwin's exclusive rename keeps a new occupant outside the bundle,
# including during rollback. Plain mv can silently nest inside a directory.
move_bundle() {
    python3 -IB "$root/scripts/promote_macos.py" bundle "$1" "$2"
}
cleanup() {
    trap '' HUP INT TERM
    if [ -n "$backup" ] && [ -e "$backup" ]; then
        if [ ! -e "$app" ] && [ ! -L "$app" ] && move_bundle "$backup" "$app"; then
            rmdir "${backup%/*}" || :
        else
            echo "Previous version retained at $backup" >&2
        fi
    elif [ -n "$backup" ]; then
        # A failed first rename can leave only the temporary parent.
        rmdir "${backup%/*}" || :
    fi
    if [ -n "$lock" ]; then rmdir "$lock"; fi
    rm -rf "$stage"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mkdir "$out/.ps3300-update.lock" || fail "Another update is in progress or the update lock is unavailable."
lock="$out/.ps3300-update.lock"
# Local builds can change while the workspace marketing version stays the same.
# Increment the installed build number only after acquiring the update lock.
build=1
if [ -e "$app" ]; then
    previous="$(plutil -extract CFBundleVersion raw -o - "$app/Contents/Info.plist")"
    major=${previous%%.*}
    case "$major" in
        ''|*[!0-9]*|?????*) fail "Unexpected local build number. Existing app left alone." ;;
    esac
    build="$(awk -v n="$major" 'BEGIN { print n+1 }')"
    [ "$build" -le 9999 ] || fail "Local build number is exhausted."
fi
original="$(PS3300_SIGN_AS="$sign_as" PS3300_INSTALL_BUILD="$build" sh "$root/scripts/bundle_macos.sh" "$bin" "$stage")"
new="$stage/PS-3300.app"
for part in "" /Contents/MacOS/ps3300; do
    codesign --verify --strict "$new$part"
    codesign -d -r- "$new$part" 2>&1 | grep -q '^designated => .*certificate' ||
        fail "Missing certificate-backed identity. Existing app left alone."
    if [ -e "$app" ]; then
        codesign --verify --strict "$app$part"
        old_rule="$(codesign -d -r- "$app$part" 2>&1 | sed -n 's/^designated => //p')"
        [ -n "$old_rule" ] || fail "Cannot verify the previous identity."
        codesign --verify --strict -R="$old_rule" "$new$part" ||
            fail "The new code does not satisfy the previous identity. Existing app left alone."
    fi
done
staged="$("$new/Contents/MacOS/ps3300" --version)" ||
    fail "Staged ps3300 --version failed. Existing app left alone."
[ "$staged" = "$original" ] ||
    fail "Staged ps3300 --version differs from the source. Existing app left alone."

# lsof exits 1 both for no matches and for inspection errors. Keep a known
# reader in this shell and close its descriptor in lsof. Only a clean scan
# reporting this shell alone establishes that nobody else has the file open.
require_idle() {
    reason="Could not check whether the $2 app is running. Existing app left alone."
    [ -f "$1" ] && [ -x "$1" ] && [ ! -L "$1" ] || fail "$reason"
    exec 9<"$1"
    if ! /usr/sbin/lsof -t +w "$1" 9<&- >"$stage/holders" 2>"$stage/lsof.error" ||
        [ -s "$stage/lsof.error" ]; then
        cat "$stage/lsof.error" >&2
        fail "$reason"
    fi
    exec 9<&-
    grep -Fxq "$$" "$stage/holders" || fail "$reason"
    printf '%s\n' "$$" >"$stage/expected"
    cmp -s "$stage/expected" "$stage/holders" ||
        fail "The $2 app is running. Quit it before replacing this copy."
}
# Finder can still be in the logging wrapper before it execs ps3300.
# A native-only bundle has no wrapper. Check the native binary last.
require_bundle_idle() {
    launcher="$1/Contents/MacOS/PS-3300"
    if [ -e "$launcher" ] || [ -L "$launcher" ]; then
        require_idle "$launcher" "$2"
    fi
    require_idle "$1/Contents/MacOS/ps3300" "$2"
}
# A launch can slip past either destination check. After moving the old
# tree, inspect both files in one pass to keep the path gap short. Require
# both known readers and no other process or descriptor, in either order.
require_moved_idle() {
    launcher="$1/Contents/MacOS/PS-3300"
    native="$1/Contents/MacOS/ps3300"
    if [ ! -e "$launcher" ] && [ ! -L "$launcher" ]; then
        require_idle "$native" destination
        return
    fi
    reason="Could not check the previous app during replacement."
    for file in "$launcher" "$native"; do
        [ -f "$file" ] && [ -x "$file" ] && [ ! -L "$file" ] || fail "$reason"
    done
    exec 8<"$launcher" 9<"$native"
    if ! /usr/sbin/lsof -Fpf +w "$launcher" "$native" 8<&- 9<&- >"$stage/holders" 2>"$stage/lsof.error" ||
        [ -s "$stage/lsof.error" ]; then
        cat "$stage/lsof.error" >&2
        fail "$reason"
    fi
    exec 8<&- 9<&-
    awk -v pid="p$$" '
        $0 == pid { own++ }
        $0 == "f8" { launcher++ }
        $0 == "f9" { native++ }
        END { exit !(NR == 3 && own == 1 && launcher == 1 && native == 1) }
    ' "$stage/holders" || fail "The previous app is running or its idle check was incomplete."
}
require_bundle_idle "$new" staged
if [ -e "$app" ]; then
    require_bundle_idle "$app" destination
    backup="$(mktemp -d "$out/.ps3300-previous.XXXXXX")/PS-3300.app"
    move_bundle "$app" "$backup"
    require_moved_idle "$backup"
fi
[ ! -e "$app" ] && [ ! -L "$app" ] || fail "The destination reappeared during replacement."
move_bundle "$new" "$app"
if [ -n "$backup" ]; then
    echo "Previous build kept at $backup" >&2
    backup=""
fi
echo "$app"
