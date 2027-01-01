#!/bin/bash
# Local checks only. The property and integration tests use their own inputs.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
checkout="$PWD"
commit=""
require_source() {
    local current changes
    current=$(git -C "$checkout" rev-parse --verify HEAD)
    changes=$(git -C "$checkout" status --porcelain --untracked-files=normal)
    if [ "$current" != "$commit" ] || [ -n "$changes" ]; then
        echo "Expected clean commit $commit. The checkout changed or has uncommitted work." >&2
        exit 1
    fi
}
if [ "$#" -eq 1 ] && [ "$1" = --commit ]; then
    commit=$(git rev-parse --verify HEAD)
    require_source
elif [ "$#" -ne 0 ]; then
    echo "Usage: $0 [--commit]" >&2
    exit 2
fi
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-4}"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
unset CARGO_TARGET_DIR UPDATE_SNAPSHOTS XDG_DATA_HOME XDG_CONFIG_HOME XDG_CACHE_HOME
for key in ${!PS3300_@}; do unset "$key"; done
root=$(mktemp -d "${TMPDIR:-/tmp}/ps3300-check.XXXXXXXX")
phase=setup

pictures() {
    find . -path ./.git -prune -o -name '*.new.png' -print > "$root/pictures" || return 1
    if [ -s "$root/pictures" ]; then
        cat "$root/pictures" >&2
        return 1
    fi
}

finish() {
    result=$?
    trap - EXIT
    if [ "$phase" != pictures ] && ! pictures; then result=1; phase=pictures; fi
    if [ "$result" -eq 0 ]; then
        local receipt=""
        if [ "${KEEP_GATE_LOGS:-0}" = 1 ]; then
            receipt=". Logs in $root"
        else
            cd "$checkout"
            rm -rf "$root"
        fi
        if [ -n "$commit" ]; then
            require_source
            printf 'Checked commit %s\n' "$commit"
        fi
        printf 'PASS  Rust, Clippy, five Python suites and snapshot checks%s\n' "$receipt"
    else
        printf 'FAIL  %s. See %s\n' "$phase" "$root" >&2
    fi
    exit "$result"
}
trap finish EXIT

if [ -n "$commit" ]; then
    phase=archive
    mkdir "$root/source"
    git archive "$commit" | tar -xf - -C "$root/source"
    cd "$root/source"
fi

check() {
    phase=$1
    shift
    (
        HOME=$(mktemp -d "$root/$phase-home.XXXXXXXX")
        TMPDIR=$(mktemp -d "$root/$phase-temp.XXXXXXXX")
        export HOME TMPDIR
        ls -la "$HOME"
        test -z "$(ls -A "$HOME")"
        "$@"
        find "$HOME" ! -type d -print > "$root/$phase-files"
        if [ -s "$root/$phase-files" ]; then
            echo 'Unexpected files in test HOME'
            cat "$root/$phase-files"
            exit 1
        fi
    ) > "$root/$phase.log" 2>&1
}

# A test run enables dev-dependencies. Check the graph a musician actually builds
# separately, before those dependencies can enable the test MIDI or audio paths.
check_production() {
    cargo tree --workspace --locked --edges normal,build --prefix none --format '{p}|{f}' > "$root/production-features"
    for package in ps3300-midi ps3300-audio; do
        grep -q "^$package " "$root/production-features" || return 1
        if grep -E "^$package .*[|][^|]*test-support" "$root/production-features"; then
            echo "Test support is enabled in the production build of $package"
            return 1
        fi
    done
    cargo check --workspace --locked
}

phase=pictures
pictures
check dependencies python3 -IB -c 'import numpy, scipy, pystoi'
check check check_production
check rust cargo test --workspace --locked --no-fail-fast
check lint cargo clippy --workspace --all-targets --locked -- -D warnings
for suite in scripts scripts/eval scripts/measure scripts/showcase scripts/speech_source; do
    check "${suite##*/}" python3 -IB -m unittest discover -s "$suite" -p 'test_*.py'
done
