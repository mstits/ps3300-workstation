#!/bin/bash
# Every property test in the workspace, many cases on a new seed per property: a run to leave
# going overnight. No synth, no MIDI port, no audio device.
#
#   scripts/props-overnight.sh [cases]     cases per property, default 2000000
#
# A failure prints its seed (PS3300_PROP_SEED=<seed> draws the same cases again) and proptest
# saves the shrunk case in that crate's tests/proptest-regressions/<test file>.txt: commit the
# file with the fix. A case that hangs is reported with its input and seed but not saved.
#
# A debug build on purpose: a release build turns overflow checks off, and an overflow is one of
# the bugs these properties have found (parse_root_note counting in i8).
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2
cases="${1:-2000000}"
mkdir -p target
log="target/props-overnight-$(date +%Y%m%d-%H%M%S).log"
export PS3300_PROP_CASES="$cases" PS3300_PROP_SEED=random
cargo test --no-fail-fast -p ps3300-core -p ps3300-midi -p ps3300-mcp \
  --test scala_props --test smf_props --test partial_patch_props --test morph_props --test sysex_props --test manifest_times \
  2>&1 | tee "$log"
status=${PIPESTATUS[0]}
echo "cases per property: $cases; seeds: random; exit $status; log: $log"
exit "$status"
