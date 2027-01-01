//! Where the workstation keeps its own files: program backups and saved
//! recordings live under the platform data directory, in `ps3300/`.
//!
//! The data directory follows each platform's convention without an extra
//! crate: `~/Library/Application Support` on macOS, `%APPDATA%` on Windows,
//! and `$XDG_DATA_HOME` or `~/.local/share` elsewhere.

use std::path::PathBuf;

/// The platform data directory, or `None` when the environment does not name
/// a home directory.
pub fn data_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library").join("Application Support"))
    } else if cfg!(windows) {
        env("APPDATA")
    } else {
        env("XDG_DATA_HOME").filter(|p| p.is_absolute()).or_else(|| env("HOME").map(|h| h.join(".local").join("share")))
    }
}

/// `<data dir>/ps3300`.
pub fn app_data_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("ps3300"))
}

/// A file or folder the app this program runs from carries in `Contents/Resources`
/// (`scripts/bundle_macos.sh` puts it there); `None` when it runs from no app, or one without it.
pub fn app_resource(name: &str) -> Option<PathBuf> {
    resource_beside(&std::env::current_exe().ok()?, name)
}

/// Look up a fixed application asset. An installed app must supply its own files.
/// A source build can move with its checkout, independently of the working directory.
pub fn bundled_or_checkout_resource(name: &str) -> Option<PathBuf> {
    bundled_or_checkout_at(&std::env::current_exe().ok()?, name, name)
}

pub(crate) fn bundled_or_checkout_at(exe: &std::path::Path, bundled: &str, source: &str) -> Option<PathBuf> {
    use std::path::{Component, Path};
    for name in [bundled, source] {
        if name.is_empty() || Path::new(name).components().any(|c| !matches!(c, Component::Normal(_))) {
            return None;
        }
    }
    let mut profile = exe.parent()?;
    if profile.ends_with("Contents/MacOS") {
        return resource_beside(exe, bundled);
    }
    if profile.ends_with("deps") {
        profile = profile.parent()?;
    }
    if let Some(target) = profile.parent().filter(|p| p.ends_with("target"))
        && let Some(root) = target.parent()
        && root.join("Cargo.toml").is_file()
        && root.join("crates/ps3300-core/Cargo.toml").is_file()
    {
        return Some(root.join(source)).filter(|p| p.exists());
    }
    // A developer can choose another target directory. Never embed the build path in a release.
    #[cfg(debug_assertions)]
    if let Some(root) = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2) {
        return Some(root.join(source)).filter(|p| p.exists());
    }
    None
}

/// [`app_resource`] for the program at `exe`, which an app keeps in `Contents/MacOS`.
fn resource_beside(exe: &std::path::Path, name: &str) -> Option<PathBuf> {
    let macos = exe.parent().filter(|d| d.ends_with("Contents/MacOS"))?;
    Some(macos.with_file_name("Resources").join(name)).filter(|p| p.exists())
}

/// `<data dir>/ps3300/backups`: a program slot's dump is saved here before
/// the slot is overwritten.
pub fn backups_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("backups"))
}

/// `<data dir>/ps3300/profiles`: one JSON file per synth unit, with its tuning
/// calibration and curve fits per panel.
pub fn profiles_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("profiles"))
}

/// `<data dir>/ps3300/voice_profiles`: one JSON file per mic input, holding the voice it has heard
/// (`policy::VoiceProfile`): its level, range, brightness, breath and register lines, which a live
/// Stage run starts from and keeps learning.
pub fn voice_profiles_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("voice_profiles"))
}

/// `<data dir>/ps3300/characters`: one JSON file per character learned from recordings
/// (`learned::Store`).
pub fn characters_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("characters"))
}

/// `<data dir>/ps3300/phrases`: one JSON file per sentence planned from a recording
/// (`phrase::Store`).
pub fn phrases_dir() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("phrases"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a program in an app's own `Contents/MacOS` finds what that app carries. Seen failing
    /// with the folder's name unchecked: a binary beside a `Resources` folder read from it.
    #[test]
    fn only_an_app_carries_resources() {
        let d = std::env::temp_dir().join(format!("ps3300-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("A.app/Contents/Resources/presets")).unwrap();
        std::fs::create_dir_all(d.join("Resources/presets")).unwrap();
        let app = d.join("A.app/Contents");
        assert_eq!(resource_beside(&app.join("MacOS/ps3300"), "presets"), Some(app.join("Resources/presets")));
        assert_eq!(resource_beside(&app.join("MacOS/ps3300"), "pot_law.json"), None);
        assert_eq!(resource_beside(&d.join("release/ps3300"), "presets"), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn source_resources_follow_the_executable_and_never_replace_a_missing_bundle_resource() {
        let root = std::env::temp_dir().join(format!("ps3300-relocated-{}", std::process::id()));
        std::fs::create_dir_all(root.join("crates/ps3300-core")).unwrap();
        std::fs::write(root.join("crates/ps3300-core/Cargo.toml"), "").unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(root.join("corpus/voice")).unwrap();
        let path = root.join("corpus/voice/fixture.wav");
        std::fs::write(&path, b"fixture").unwrap();
        for rel in ["target/release/ps3300", "target/debug/deps/ps3300-test"] {
            let exe = root.join(rel);
            let name = "corpus/voice/fixture.wav";
            assert_eq!(bundled_or_checkout_at(&exe, name, name), Some(path.clone()));
            assert_eq!(bundled_or_checkout_at(&exe, "../Cargo.toml", "../Cargo.toml"), None);
        }
        let exe = root.join("target/release/P.app/Contents/MacOS/ps3300");
        for name in ["corpus/voice/fixture.wav", "corpus/voice/paired_A.wav"] {
            assert_eq!(bundled_or_checkout_at(&exe, name, name), None);
        }
        let carried = root.join("target/release/P.app/Contents/Resources/pot_law.json");
        std::fs::create_dir_all(carried.parent().unwrap()).unwrap();
        std::fs::write(&carried, b"fixture").unwrap();
        assert_eq!(bundled_or_checkout_at(&exe, "pot_law.json", crate::pot_law::TABLE_PATH), Some(carried));
    }

    #[test]
    fn backups_sit_under_the_app_data_dir() {
        if let (Some(app), Some(backups), Some(profiles)) = (app_data_dir(), backups_dir(), profiles_dir()) {
            assert!(app.is_absolute());
            assert!(app.ends_with("ps3300"));
            assert_eq!(backups.parent(), Some(app.as_path()));
            assert_eq!(profiles.parent(), Some(app.as_path()));
        }
    }
}
