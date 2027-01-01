#!/bin/sh
# Make the certificate scripts/bundle_macos.sh signs PS-3300.app with, so macOS keeps the app's
# microphone permission from one build to the next. Run it once on a Mac.
#
#   scripts/make_signing_cert.sh
#
# It puts "PS-3300 Local Signing" in your login keychain. The private key cannot be exported again,
# only /usr/bin/codesign may use it unasked, and no other Mac trusts it: it is for apps built and run
# here. To take it back, delete the certificate and its key in Keychain Access.
set -eu
umask 077

name="PS-3300 Local Signing"
if security find-identity -p codesigning | grep -qF "\"$name\""; then
    echo "$name is in the keychain already" >&2
    exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT
cat > "$work/cert.cnf" <<CONF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CONF
/usr/bin/openssl req -x509 -newkey rsa:2048 -sha256 -days 7300 -nodes \
    -keyout "$work/key.pem" -out "$work/cert.pem" -config "$work/cert.cnf" 2> /dev/null
# The keychain takes a key and its certificate only in a file with a password. This one lives for the
# next two commands.
/usr/bin/openssl rand -hex 24 > "$work/pass"
/usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -name "$name" \
    -out "$work/both.p12" -passout "file:$work/pass"
security import "$work/both.p12" -k "$HOME/Library/Keychains/login.keychain-db" \
    -P "$(cat "$work/pass")" -x -T /usr/bin/codesign >&2
echo "made $name. scripts/bundle_macos.sh signs with it from now on" >&2
