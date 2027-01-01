//! A folder of a test's own. It stands here and not in a test module so that the tests of every
//! crate over this one take theirs from one place. The program itself has no use for it.
//!
//! Tests of one binary run side by side in one process. A folder named by a tag and the process id
//! is shared by any two that hit on the same tag, and each clears it under the other.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// A path in the temporary folder that no other call in this process gets, whatever `name` it gives.
/// Nothing stands there: what a process that had the same id left is cleared. The caller makes the
/// folder, and takes it away when done.
pub fn fresh(name: &str) -> PathBuf {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let nth = MADE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ps3300-{name}-{}-{nth}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seen failing with the count left out of the name: both got one folder, and the second call
    /// cleared what the first test had in it.
    #[test]
    fn two_folders_of_one_name_differ_and_the_second_leaves_the_first_alone() {
        let first = fresh("test-dir");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::write(first.join("kept"), "x").unwrap();
        let second = fresh("test-dir");
        assert!(first.join("kept").exists(), "the second call cleared the first one's folder");
        assert_ne!(first, second);
        assert!(!second.exists());
        std::fs::remove_dir_all(&first).unwrap();
    }
}
