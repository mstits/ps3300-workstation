//! Where a tool may write a file whose path came from a caller.
//!
//! A relative path resolves under a default root. An absolute path is taken
//! only when its parent, with every symlink resolved, lies under the default
//! root or under a directory named in `PS3300_SAVE_DIRS`. A path with a `..`
//! component, a target that is itself a symlink, or the wrong extension is
//! refused. Directories the path needs below an allowed root are created,
//! and only after the check.
//!
//! The check is made before the write, which can come much later (a take
//! is saved after it plays). So the write must not open the path itself:
//! [`write_replacing`] here, and `ps3300_audio::wav::write_mono` for takes,
//! write a new file beside it and rename that onto it, which replaces a
//! symlink or hard link at the path instead of writing through it.
//!
//! [`SaveJail::resolve_existing`] is the read side: the same roots, the
//! whole path resolved, and nothing created.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Extra directories a caller may save under, separated like `PATH`
/// (colons on macOS and Linux).
pub const SAVE_DIRS_ENV: &str = "PS3300_SAVE_DIRS";

/// The further folders a tool may save under: those `PS3300_SAVE_DIRS` lists when it is set,
/// else the Save folders the process launched with ([`crate::settings::launch`]).
pub fn extra_dirs() -> Vec<PathBuf> {
    extra_dirs_from(std::env::var_os(SAVE_DIRS_ENV), crate::settings::launch().map(|s| s.save_dirs.as_slice()))
}

/// [`extra_dirs`] from the variable's value and the saved folders: a variable that is set, even
/// to nothing, wins.
fn extra_dirs_from(env: Option<std::ffi::OsString>, saved: Option<&[PathBuf]>) -> Vec<PathBuf> {
    match env {
        Some(v) => std::env::split_paths(&v).collect(),
        None => saved.map(<[PathBuf]>::to_vec).unwrap_or_default(),
    }
}

/// A refused or failed save path. The message names the allowed roots and
/// the environment variable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SaveRefused(pub String);

/// The roots one kind of file may be saved under.
#[derive(Debug, Clone)]
pub struct SaveJail {
    /// Where relative paths go. `None` when the platform has no data
    /// directory: relative paths are then refused.
    default_root: Option<PathBuf>,
    /// Further roots for absolute paths.
    extra_roots: Vec<PathBuf>,
    /// Required extension without the dot, compared ignoring case.
    extension: Option<&'static str>,
    /// What the path is for, in messages ("save_wav").
    what: &'static str,
    /// Whether `PS3300_SAVE_DIRS` can widen this jail; refusals say so only then.
    env_widens: bool,
}

impl SaveJail {
    /// A jail with these roots only. `extra_roots` stands in for the
    /// environment list, so tests need not change the process environment.
    pub fn new(what: &'static str, default_root: Option<PathBuf>, extra_roots: Vec<PathBuf>) -> Self {
        let env_widens = !extra_roots.is_empty();
        Self { default_root, extra_roots, extension: None, what, env_widens }
    }

    /// Default root plus the save folders ([`extra_dirs`]).
    pub fn with_env(what: &'static str, default_root: Option<PathBuf>) -> Self {
        Self { env_widens: true, ..Self::new(what, default_root, extra_dirs()) }
    }

    /// WAV recordings: `<data dir>/ps3300/recordings` and `PS3300_SAVE_DIRS`,
    /// `.wav` only.
    pub fn recordings(what: &'static str, root: Option<&std::path::Path>) -> Self {
        Self::with_env(what, root.map(|d| d.join("recordings"))).require_extension("wav")
    }

    pub fn require_extension(mut self, ext: &'static str) -> Self {
        self.extension = Some(ext);
        self
    }

    fn refuse(&self, requested: &str, why: &str) -> SaveRefused {
        let default = match &self.default_root {
            Some(d) => format!("a relative path is saved under {}", d.display()),
            None => "relative paths are refused (no data directory on this system)".to_string(),
        };
        let absolute = if self.env_widens {
            let extra = if self.extra_roots.is_empty() {
                "none set".to_string()
            } else {
                self.extra_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
            };
            format!(
                "an absolute path must lie under that directory or under a save folder: the Save folders in the window's Settings, \
                 or those listed in {SAVE_DIRS_ENV} (colon-separated), which wins when set; currently {extra}"
            )
        } else {
            "an absolute path must lie under that directory".to_string()
        };
        let ext = self.extension.map(|e| format!(" The file must end in .{e}.")).unwrap_or_default();
        SaveRefused(format!("{} {requested:?} refused: {why}. Allowed: {default}; {absolute}.{ext}", self.what))
    }

    /// The allowed roots that exist, symlinks resolved. The default root is
    /// created if missing.
    fn canonical_roots(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(d) = &self.default_root {
            let _ = std::fs::create_dir_all(d);
            out.extend(d.canonicalize().ok());
        }
        out.extend(self.extra_roots.iter().filter(|p| p.is_absolute()).filter_map(|p| p.canonicalize().ok()));
        out
    }

    /// Resolve `requested` to the path to write, or refuse it. Creates the
    /// directories the path needs once it is known to be inside a root.
    pub fn resolve(&self, requested: &str) -> Result<PathBuf, SaveRefused> {
        let path = Path::new(requested.trim());
        if path.as_os_str().is_empty() {
            return Err(self.refuse(requested, "the path is empty"));
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(self.refuse(requested, "it contains \"..\""));
        }
        let Some(name) = path.file_name().filter(|_| !requested.trim().ends_with(['/', '\\'])) else {
            return Err(self.refuse(requested, "it names a directory, not a file"));
        };
        if let Some(ext) = self.extension
            && !Path::new(name).extension().and_then(OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            return Err(self.refuse(requested, &format!("it does not end in .{ext}")));
        }
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            match &self.default_root {
                Some(root) => root.join(path),
                None => return Err(self.refuse(requested, "it is relative")),
            }
        };
        let parent = candidate.parent().unwrap_or(Path::new("/"));
        let roots = self.canonical_roots();
        let inside = |p: &Path| roots.iter().any(|r| p.starts_with(r));

        // Check the deepest directory that exists before creating anything
        // below it: a symlink there would carry the new directories elsewhere.
        let mut existing = parent;
        while !existing.exists() {
            match existing.parent() {
                Some(up) => existing = up,
                None => break,
            }
        }
        let resolved = existing.canonicalize().map_err(|e| self.refuse(requested, &format!("{}: {e}", existing.display())))?;
        if !inside(&resolved) {
            return Err(self.refuse(requested, &format!("{} is outside the allowed directories", resolved.display())));
        }
        std::fs::create_dir_all(parent).map_err(|e| self.refuse(requested, &format!("could not create {}: {e}", parent.display())))?;
        let parent = parent.canonicalize().map_err(|e| self.refuse(requested, &format!("{}: {e}", parent.display())))?;
        if !inside(&parent) {
            return Err(self.refuse(requested, &format!("{} is outside the allowed directories", parent.display())));
        }
        let target = parent.join(name);
        if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(self.refuse(requested, "the file is a symlink, and writing would follow it"));
        }
        if target.is_dir() {
            return Err(self.refuse(requested, "it names a directory, not a file"));
        }
        Ok(target)
    }

    /// Where relative paths go, as given (not resolved, not created).
    pub fn default_root(&self) -> Option<&Path> {
        self.default_root.as_deref()
    }

    /// Resolve `requested` to a file that exists inside a root, for reading. Nothing is created.
    /// The whole path is resolved, every symlink and `..` included, and the file it lands on
    /// must lie under a root, so a link or a `..` that leads out is refused.
    pub fn resolve_existing(&self, requested: &str) -> Result<PathBuf, SaveRefused> {
        let path = Path::new(requested.trim());
        if path.as_os_str().is_empty() {
            return Err(self.refuse(requested, "the path is empty"));
        }
        if let Some(ext) = self.extension
            && !path.extension().and_then(OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            return Err(self.refuse(requested, &format!("it does not end in .{ext}")));
        }
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            match &self.default_root {
                Some(root) => root.join(path),
                None => return Err(self.refuse(requested, "it is relative")),
            }
        };
        let resolved = candidate.canonicalize().map_err(|e| self.refuse(requested, &format!("{e}")))?;
        let mut roots: Vec<PathBuf> = self.default_root.iter().filter_map(|d| d.canonicalize().ok()).collect();
        roots.extend(self.extra_roots.iter().filter(|p| p.is_absolute()).filter_map(|p| p.canonicalize().ok()));
        if !roots.iter().any(|r| resolved.starts_with(r)) {
            return Err(self.refuse(requested, &format!("{} is outside the allowed directories", resolved.display())));
        }
        if !resolved.is_file() {
            return Err(self.refuse(requested, "it names a directory, not a file"));
        }
        Ok(resolved)
    }
}

/// Write `bytes` to `target` by way of a new file beside it, created only
/// if nothing has that name and then renamed onto `target`. A symlink or a
/// hard link at `target` is replaced, never written through.
pub fn write_replacing(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_staged(target, bytes, true, || Ok(()))
}

/// Publish only a complete new file. A competing creator wins the name.
pub(crate) fn write_new(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_staged(target, bytes, false, || Ok(()))
}

/// Replace a file only if the caller still has permission after staging and syncing.
pub fn write_replacing_if(target: &Path, bytes: &[u8], publish: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
    write_staged(target, bytes, true, publish)
}

fn write_staged(target: &Path, bytes: &[u8], replace: bool, publish: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = target.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file name"))?;
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let part = dir.join(format!(".{}.{}-{n}.part", name.to_string_lossy(), std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&part)?;
    let written = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        publish()?;
        if replace {
            std::fs::rename(&part, target)
        } else {
            std::fs::hard_link(&part, target)
        }
    })();
    if !replace || written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp dir, symlinks resolved.
    fn tmp(tag: &str) -> PathBuf {
        let d = crate::test_dir::fresh(&format!("jail-{tag}"));
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    fn wav_jail(root: &Path, extra: Vec<PathBuf>) -> SaveJail {
        SaveJail::new("save_wav", Some(root.to_path_buf()), extra).require_extension("wav")
    }

    /// The save folders are the variable's when it is set, even to nothing, and else the ones
    /// saved in the settings the process launched with; a process that read no settings has none.
    #[test]
    fn the_save_folders_are_the_variable_s_else_the_saved_ones() {
        let saved = [PathBuf::from("/saved/a"), PathBuf::from("/saved/b")];
        assert_eq!(extra_dirs_from(None, Some(&saved)), saved.to_vec(), "no variable: the saved folders");
        let env = std::env::join_paths(["/env/x"]).unwrap();
        assert_eq!(extra_dirs_from(Some(env), Some(&saved)), [PathBuf::from("/env/x")], "the variable wins");
        assert!(extra_dirs_from(Some("".into()), Some(&saved)).iter().all(|p| !p.is_absolute()), "set to nothing: no folder");
        assert!(extra_dirs_from(None, None).is_empty());
    }

    #[test]
    fn a_relative_path_lands_under_the_default_root() {
        let base = tmp("rel");
        let root = base.join("recordings");
        let jail = wav_jail(&root, vec![]);
        assert_eq!(jail.resolve("take.wav").unwrap(), root.join("take.wav"));
        assert_eq!(jail.resolve("2026/dec/take.WAV").unwrap(), root.join("2026/dec/take.WAV"));
        assert!(root.join("2026/dec").is_dir(), "directories below the root are created");
        assert_eq!(jail.resolve("./a/./b.wav").unwrap(), root.join("a/b.wav"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_absolute_path_is_allowed_only_under_a_root() {
        let base = tmp("abs");
        let root = base.join("recordings");
        let allowed = base.join("allowed");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let jail = wav_jail(&root, vec![allowed.clone(), PathBuf::from("relative/ignored")]);
        let inside_root = root.join("x.wav");
        assert_eq!(jail.resolve(inside_root.to_str().unwrap()).unwrap(), inside_root);
        let in_allowed = allowed.join("sub/y.wav");
        assert_eq!(jail.resolve(in_allowed.to_str().unwrap()).unwrap(), in_allowed);
        let err = jail.resolve(elsewhere.join("z.wav").to_str().unwrap()).unwrap_err().0;
        assert!(err.contains("outside the allowed directories"), "{err}");
        assert!(err.contains(SAVE_DIRS_ENV) && err.contains(&root.display().to_string()) && err.contains(&allowed.display().to_string()), "{err}");
        assert!(!elsewhere.join("z.wav").exists());
        // Refused before any directory is made outside a root.
        assert!(jail.resolve(elsewhere.join("new/dir/z.wav").to_str().unwrap()).is_err());
        assert!(!elsewhere.join("new").exists());
        let err = jail.resolve("/etc/passwd.wav").unwrap_err().0;
        assert!(err.contains("outside"), "{err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dotdot_is_refused_anywhere_in_the_path() {
        let base = tmp("dotdot");
        let root = base.join("recordings");
        let jail = wav_jail(&root, vec![]);
        for p in ["../x.wav", "a/../../x.wav", "a/../b.wav"] {
            let err = jail.resolve(p).unwrap_err().0;
            assert!(err.contains("\"..\""), "{p}: {err}");
        }
        let abs = format!("{}/../x.wav", root.display());
        assert!(jail.resolve(&abs).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_carry_a_save_outside() {
        let base = tmp("symlink");
        let root = base.join("recordings");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let jail = wav_jail(&root, vec![]);

        let err = jail.resolve("escape/x.wav").unwrap_err().0;
        assert!(err.contains("outside the allowed directories"), "{err}");
        // Not even the directories get made through the link.
        assert!(jail.resolve("escape/new/x.wav").is_err());
        assert!(!outside.join("new").exists());

        // A file that is a symlink is refused even when it points inside.
        std::fs::write(outside.join("victim.wav"), b"keep").unwrap();
        std::os::unix::fs::symlink(outside.join("victim.wav"), root.join("trap.wav")).unwrap();
        let err = jail.resolve("trap.wav").unwrap_err().0;
        assert!(err.contains("symlink"), "{err}");
        std::fs::write(root.join("real.wav"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("real.wav"), root.join("alias.wav")).unwrap();
        assert!(jail.resolve("alias.wav").is_err());

        // A root reached through a symlink still works: roots are compared resolved.
        let link_root = base.join("link-root");
        std::os::unix::fs::symlink(&root, &link_root).unwrap();
        let via_link = wav_jail(&link_root, vec![]);
        assert_eq!(via_link.resolve("ok.wav").unwrap(), root.join("ok.wav"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A path checked by `resolve` can gain a link before the write: a
    /// symlink planted afterwards, or a hard link that was there all along
    /// (which `resolve` cannot see). The write replaces either one.
    #[cfg(unix)]
    #[test]
    fn a_link_at_a_checked_path_is_replaced_not_written_through() {
        let base = tmp("late-link");
        let root = base.join("recordings");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim.json");
        std::fs::write(&victim, b"keep").unwrap();
        let jail = SaveJail::new("preset", Some(root.clone()), vec![]).require_extension("json");

        std::fs::hard_link(&victim, root.join("hard.json")).unwrap();
        let hard = jail.resolve("hard.json").unwrap();
        write_replacing(&hard, b"new").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert_eq!(std::fs::read(&hard).unwrap(), b"new");

        let late = jail.resolve("late.json").unwrap();
        std::os::unix::fs::symlink(&victim, &late).unwrap();
        write_replacing(&late, b"new").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert!(!std::fs::symlink_metadata(&late).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&late).unwrap(), b"new");

        let names: Vec<String> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".part")), "{names:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_wav_files_and_only_files() {
        let base = tmp("ext");
        let root = base.join("recordings");
        let jail = wav_jail(&root, vec![]);
        for p in ["take.mp3", "take", "take.wav.sh", "take.wav/"] {
            assert!(jail.resolve(p).is_err(), "{p}");
        }
        std::fs::create_dir_all(root.join("dir.wav")).unwrap();
        assert!(jail.resolve("dir.wav").unwrap_err().0.contains("directory"));
        assert!(jail.resolve("").is_err());
        assert!(jail.resolve("take.wav").is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_env_allow_list_is_split_like_path() {
        let base = tmp("env");
        let a = base.join("a");
        let b = base.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let joined = std::env::join_paths([&a, &b]).unwrap();
        let extra: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        let jail = wav_jail(&base.join("recordings"), extra);
        assert!(jail.resolve(b.join("x.wav").to_str().unwrap()).is_ok());
        assert!(jail.resolve(a.join("x.wav").to_str().unwrap()).is_ok());
        assert!(jail.resolve(base.join("x.wav").to_str().unwrap()).is_err(), "the parent of the roots is not a root");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Reading goes through the same roots: `..`, an absolute path and a symlink that land
    /// outside are refused, and nothing is created on the way.
    #[cfg(unix)]
    #[test]
    fn a_read_stays_inside_the_roots() {
        let base = tmp("read");
        let root = base.join("recordings");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("voice")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("voice/take.wav"), b"in").unwrap();
        std::fs::write(outside.join("secret.wav"), b"out").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.wav"), root.join("link.wav")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir-link")).unwrap();
        let jail = wav_jail(&root, vec![]);

        assert_eq!(jail.resolve_existing("voice/take.wav").unwrap(), root.join("voice/take.wav"));
        assert_eq!(jail.resolve_existing("voice/../voice/take.wav").unwrap(), root.join("voice/take.wav"), "a .. that stays inside is fine");
        let secret = outside.join("secret.wav");
        for p in ["../outside/secret.wav", "voice/../../outside/secret.wav", secret.to_str().unwrap(), "link.wav", "dir-link/secret.wav"] {
            let err = jail.resolve_existing(p).unwrap_err().0;
            assert!(err.contains("outside the allowed directories"), "{p}: {err}");
        }
        assert!(jail.resolve_existing("missing.wav").is_err());
        assert!(!root.join("missing.wav").exists());
        assert!(jail.resolve_existing("voice/take.txt").unwrap_err().0.contains(".wav"));
        std::fs::create_dir_all(root.join("d.wav")).unwrap();
        assert!(jail.resolve_existing("d.wav").unwrap_err().0.contains("directory"));
        let none = base.join("none");
        assert!(wav_jail(&none, vec![]).resolve_existing("x.wav").is_err());
        assert!(!none.exists(), "a read creates no root");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn no_data_dir_refuses_relative_paths() {
        let base = tmp("nodata");
        let jail = SaveJail::new("save_wav", None, vec![base.clone()]).require_extension("wav");
        assert!(jail.resolve("x.wav").unwrap_err().0.contains("relative paths are refused"));
        assert!(jail.resolve(base.join("x.wav").to_str().unwrap()).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }
}
