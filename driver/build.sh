#!/bin/sh
# Builds the PS-3300 Call audio driver into target/driver/PS3300Call.driver and prints the
# commands that install and remove it. It never runs sudo: you run the printed command yourself.
#
#   driver/build.sh             build, sign for this Mac, print the install and uninstall commands
#   driver/build.sh --commands  print the commands only
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out="$root/target/driver"
if [ -n "${PS3300_PACKAGE_STAGE:-}" ]; then
    out="$PS3300_PACKAGE_STAGE/built-driver"
    mkdir "$out"
fi
bundle="$out/PS3300Call.driver"
hal=/Library/Audio/Plug-Ins/HAL
installed="$hal/PS3300Call.driver"

commands() {
    echo "First install only (asks for your password and restarts audio). Use a newer numbered installer to upgrade:"
    quoted=$(printf '%s' "$bundle" | sed "s/'/'\\\\''/g")
    body=$(sed "s/'/'\\\\''/g" "$here/install-first.sh")
    printf "  sudo /bin/sh -c '%s' sh '%s'\n" "$body" "$quoted"
    echo "Uninstall:"
    echo "  sudo sh -c 'rm -rf $installed && killall coreaudiod'"
}

if [ "${1:-}" = "--commands" ]; then
    commands
    exit 0
fi

rm -rf "$bundle"
mkdir -p "$bundle/Contents/MacOS"
cp "$here/Info.plist" "$bundle/Contents/Info.plist"
xcrun clang -bundle -O2 -Wall -Wextra -Werror -arch arm64 -arch x86_64 -mmacosx-version-min=11.0 \
    -framework CoreAudio -framework CoreFoundation \
    -o "$bundle/Contents/MacOS/PS3300Call" "$here/PS3300Call.c"
if [ -n "${PS3300_PACKAGE_STAGE:-}" ] && [ -n "${PS3300_PACKAGE_BUILD:-}" ]; then
    plutil -replace CFBundleVersion -string "$PS3300_PACKAGE_BUILD" "$bundle/Contents/Info.plist"
fi
plutil -lint "$bundle/Contents/Info.plist" >/dev/null
chmod -R u=rwX,go=rX "$bundle"
if [ "${PS3300_PACKAGE_RELEASE:-no}" = yes ]; then
    codesign --force --options runtime --timestamp --sign "${PS3300_SIGN_AS:?}" "$bundle"
else
    codesign --force --sign - "$bundle"
fi
chmod -R u=rwX,go=rX "$bundle"
codesign --verify --strict --all-architectures "$bundle"
xcrun clang -O1 -Wall -Wextra -Werror -framework CoreAudio -framework CoreFoundation \
    -o "$out/selftest" "$here/selftest.c"
"$out/selftest" "$bundle"
echo "Built $bundle"
commands
