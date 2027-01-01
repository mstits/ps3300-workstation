//! The presets an installed app carries, copied to a folder the person can write to.
//!
//! An app in `/Applications` has its factory presets inside it, where nothing may be saved. At
//! each launch [`copy_out`] brings the person's folder up to date from them, and leaves what the
//! person did alone: a preset they edited stays edited, one they deleted stays deleted, and one
//! of their own under a factory name is never written over. A record beside the folder holds the
//! checksum of each file as it was copied, which is how an edit is told from an old version.
//!
//! Two processes may do this at once (the window and an MCP bridge started together). Each file
//! is written under a name of the process's own and renamed into place, and both write the same
//! bytes, so whichever is last changes nothing.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// What one [`copy_out`] did, as file names.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CopiedOut {
    /// New in this version of the app, or the first copy.
    pub added: Vec<String>,
    /// Replaced by this version's, the copy there being the one an older version left.
    pub updated: Vec<String>,
    /// Changed in this version of the app and edited by the person: theirs stays.
    pub kept: Vec<String>,
}

/// FNV-1a over the file. It tells an edit from a copy; it is no defence against forgery.
fn checksum(bytes: &[u8]) -> String {
    let h = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{h:016x}")
}

fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    let part = path.with_file_name(name);
    let done = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// `None` when there is no such file.
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Bring the presets folder `to` up to date from the app's own `from`, keeping the record at
/// `record`. With `to` gone, everything is copied afresh. A record that cannot be read counts as
/// empty: nothing of the person's is written over, though a preset they deleted comes back.
pub fn copy_out(from: &Path, to: &Path, record: &Path) -> io::Result<CopiedOut> {
    let mut known: BTreeMap<String, String> = match read(record)? {
        Some(b) if to.is_dir() => serde_json::from_slice(&b).unwrap_or_default(),
        _ => BTreeMap::new(),
    };
    let before = known.clone();
    std::fs::create_dir_all(to)?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") && !name.starts_with('.') && entry.file_type()?.is_file() {
            names.push(name);
        }
    }
    names.sort();
    let mut done = CopiedOut::default();
    for name in names {
        let ours = std::fs::read(from.join(&name))?;
        let sum = checksum(&ours);
        let theirs = read(&to.join(&name))?.map(|b| checksum(&b));
        match (known.get(&name), theirs) {
            (Some(_), None) => {}
            (None, None) => {
                write_whole(&to.join(&name), &ours)?;
                known.insert(name.clone(), sum);
                done.added.push(name);
            }
            (_, Some(t)) if t == sum => {
                known.insert(name, sum);
            }
            (Some(copied), Some(t)) if *copied == t => {
                write_whole(&to.join(&name), &ours)?;
                known.insert(name.clone(), sum);
                done.updated.push(name);
            }
            (_, Some(_)) => done.kept.push(name),
        }
    }
    if known != before {
        write_whole(record, &serde_json::to_vec_pretty(&known)?)?;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(tag: &str) -> Self {
            let d = crate::test_dir::fresh(&format!("bundled-{tag}"));
            std::fs::create_dir_all(d.join("app")).unwrap();
            Self(d)
        }

        fn ship(&self, name: &str, text: &str) {
            std::fs::write(self.0.join("app").join(name), text).unwrap();
        }

        fn mine(&self, name: &str) -> PathBuf {
            self.0.join("mine").join(name)
        }

        fn text(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.mine(name)).ok()
        }

        fn launch(&self) -> CopiedOut {
            copy_out(&self.0.join("app"), &self.0.join("mine"), &self.0.join("record.json")).unwrap()
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A new version of the app replaces the copy it left and nothing else: the edited, the
    /// deleted and the person's own file of a factory name each stay as the person has them. Seen
    /// failing with an edited file replaced, and with a deleted one copied again.
    #[test]
    fn a_new_version_leaves_what_the_person_did_alone() {
        let d = Dirs::new("version");
        for n in ["edited.json", "deleted.json", "untouched.json"] {
            d.ship(n, "v1");
        }
        assert_eq!(d.launch().added, ["deleted.json", "edited.json", "untouched.json"]);
        assert_eq!(d.launch(), CopiedOut::default(), "a second launch changes nothing");

        std::fs::write(d.mine("edited.json"), "theirs").unwrap();
        std::fs::remove_file(d.mine("deleted.json")).unwrap();
        std::fs::write(d.mine("new.json"), "also theirs").unwrap();
        for n in ["edited.json", "deleted.json", "untouched.json", "new.json", "newer.json"] {
            d.ship(n, "v2");
        }
        let done = d.launch();
        assert_eq!(done.updated, ["untouched.json"]);
        assert_eq!(done.added, ["newer.json"]);
        assert_eq!(done.kept, ["edited.json", "new.json"]);
        assert_eq!(d.text("edited.json").as_deref(), Some("theirs"));
        assert_eq!(d.text("new.json").as_deref(), Some("also theirs"));
        assert_eq!(d.text("deleted.json"), None);
        assert_eq!(d.text("untouched.json").as_deref(), Some("v2"));
        assert!(std::fs::read_dir(d.0.join("mine")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".part")), "no part file is left");
    }

    /// The whole folder deleted is a fresh start, and a broken record writes over nothing. Seen
    /// failing with the record kept for a folder that is gone, and with an unrecorded file replaced.
    #[test]
    fn a_missing_folder_starts_over_and_a_broken_record_keeps_edits() {
        let d = Dirs::new("over");
        d.ship("a.json", "v1");
        d.launch();
        std::fs::remove_dir_all(d.0.join("mine")).unwrap();
        assert_eq!(d.launch().added, ["a.json"]);

        std::fs::write(d.mine("a.json"), "theirs").unwrap();
        std::fs::write(d.0.join("record.json"), "{").unwrap();
        assert_eq!(d.launch().kept, ["a.json"]);
        assert_eq!(d.text("a.json").as_deref(), Some("theirs"));
    }
}
