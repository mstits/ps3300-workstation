#!/bin/sh
# Focused offline integration checks. No ignored hardware checks, CLI launches
# or installation steps. Requires the locked dependencies in Cargo's cache.
set -eu
echo "Focused checks only. This skips screenshots, stdio_clean and live_path_threads. Run the full workspace gate separately." >&2
cd "$(dirname "$0")/.."
scratch=$(mktemp -d "${TMPDIR:-/tmp}/ps3300-check.XXXXXXXX")
trap 'rm -f "$scratch/result" "$scratch/counts"; rmdir "$scratch"' EXIT
trap 'exit 1' HUP INT TERM

check() {
    printf '\nChecking %s\n' "$*"
    if ! cargo test --offline --locked --color never "$@" >"$scratch/result"; then
        cat "$scratch/result"
        exit 1
    fi
    # A renamed filter can make cargo test succeed with no checks run.
    awk '/^test result:/ {
            print
            if ($3 != "ok." || $4 == 0) exit 1
            seen++
        }
        END { if (!seen) exit 1 }' "$scratch/result" || {
        echo "Expected a nonempty passing test suite" >&2
        exit 1
    }
    awk '/^test result:/ {print $4, $8}' "$scratch/result" >>"$scratch/counts"
}

check -p ps3300-app --bin ps3300 -- app::sound_lab app::start sound_lab_find_ sound_lab_motion_ picker_patch_only \
    the_window_logs_which_trajectory a_window_load_of_an_old_preset the_window_s_preset_list \
    the_guard_stops_a_loud_preset the_window_s_trajectories_are_watched a_start_the_worker_refuses
check -p ps3300-mcp --lib -- every_tool_description_holds list_presets_reports_motion list_presets_shows_what \
    the_preset_tools_list_load the_call_output_is_set_by_an_agent the_descriptions_fit_and_the_port
check -p ps3300-core --lib -- preset::tests save_jail::tests
check -p ps3300-audio --lib -- call::tests vocoder::tests
check -p ps3300-midi --lib -- runner::tests timeline::tests scheduler::tests layout::tests
check -p ps3300-app --test parity
check -p ps3300-audio --test golden
check -p ps3300-mcp --test gesture_band_levels --test manifest_times
check -p ps3300-core --test morph_props --test partial_patch_props --test scala_props --test smf_props
check -p ps3300-midi --test sysex_props
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
awk '{passed += $1; ignored += $2} END {printf "Focused offline checks: %d passed, %d ignored. Workspace lint passed. Full workspace gate still required.\n", passed, ignored}' "$scratch/counts"
