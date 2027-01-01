//! The Unix clock the MCP crate stamps with: one reading in milliseconds and one in whole
//! seconds. A time in a unit comes from the clock in that unit. A test fails when another file in
//! this crate reads the Unix clock itself, or scales a seconds reading up to milliseconds.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch; 0 when the system clock is set before it.
pub fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Whole seconds since the Unix epoch; 0 when the system clock is set before it.
pub fn unix_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Nanoseconds since the Unix epoch, for seeding a hash; 0 when the clock is set before it.
pub fn unix_ns() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

/// Whole seconds from the Unix epoch to `t`, such as a file's modified time; None before it.
pub fn unix_s_of(t: SystemTime) -> Option<u64> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every source file of this crate but this one, as (file name, text).
    fn sources() -> Vec<(String, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if path.extension().is_some_and(|e| e == "rs") && name != "clock.rs" {
                out.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
        assert!(out.len() >= 20, "the crate's source files were found: {}", out.len());
        out
    }

    /// A line that multiplies a seconds reading by 1000: the time it makes looks like
    /// milliseconds and is up to 999 ms early.
    fn scales_seconds_up(line: &str) -> bool {
        let code = line.split("//").next().unwrap_or_default();
        let seconds = ["unix_s()", "as_secs()"].iter().any(|s| code.contains(s));
        let up = ["* 1000", "*1000", "* 1_000", "mul(1000)", "mul(1_000)"].iter().any(|s| code.contains(s));
        seconds && up
    }

    #[test]
    fn one_unix_clock_and_no_seconds_scaled_to_milliseconds() {
        for (name, text) in sources() {
            for (i, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                assert!(!code.contains("UNIX_EPOCH"), "{name}:{}: reads the Unix clock itself; use crate::clock", i + 1);
                assert!(!scales_seconds_up(line), "{name}:{}: scales a seconds reading to milliseconds; read clock::unix_ms", i + 1);
            }
        }
        assert!(scales_seconds_up("let started_ms = now_unix_s() * 1000;"), "the check sees the 26d88ff line");
        assert!(!scales_seconds_up("let at = clock::unix_ms();"));
    }

    #[test]
    fn the_two_readings_agree() {
        let (s, ms, s2) = (unix_s(), unix_ms(), unix_s());
        assert!(ms / 1000 >= s && ms / 1000 <= s2, "{s} {ms} {s2}");
    }
}
