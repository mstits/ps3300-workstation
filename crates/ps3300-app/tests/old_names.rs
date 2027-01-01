//! Names the workstation no longer uses stay out of the code, the pages, the presets, the scripts
//! and the file names.

use std::path::{Path, PathBuf};

/// Each folder read, and the fewest files it may hold. Fewer means the folder moved and the test
/// reads nothing there.
const FOLDERS: [(&str, usize); 9] = [
    ("crates", 1000),
    ("docs", 60),
    ("presets", 74),
    ("reference", 25),
    ("scripts", 150),
    ("driver", 5),
    ("assets", 3),
    ("corpus", 5),
    ("vendor", 13),
];

/// The files read beside the folders.
const FILES: [&str; 10] = [
    "README.md",
    "CHANGELOG.md",
    "CODE_OF_CONDUCT.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    "SUPPORT.md",
    "LICENSE",
    "THIRD-PARTY-NOTICES",
    "Cargo.toml",
    "Cargo.lock",
];

/// Old names, in any case, in a text or a file name. The last one stood in a sample scene's name.
const ANY_CASE: [&str; 5] = ["droid", "wintermute", "neuromancer", "nueromancer", "deckard"];

/// Old names in a text, as written.
const AS_WRITTEN: [&str; 7] = ["StageMode::Ai", "\"ai\"", "\"AI\"", "ai_mode", "AiLook", "AiTick", "| AI |"];

/// Old names in a file name, as written.
const IN_A_FILE_NAME: [&str; 2] = ["_ai_", "_ai."];

/// The phone system's name holds one of the old names. These files name that system.
const NAME_THE_PHONE_SYSTEM: [&str; 4] = ["Cargo.lock", "THIRD-PARTY-NOTICES", "vendor/egui-wgpu/src/setup.rs", "vendor/egui-wgpu/src/winit.rs"];
const PHONE_SYSTEM: &str = "android";

/// This file, which has to spell the names.
const THIS_FILE: &str = "crates/ps3300-app/tests/old_names.rs";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every file under `dir`, by its path from the root.
fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "__pycache__") {
                walk(&path, root, out);
            }
        } else {
            out.push(path.strip_prefix(root).unwrap().to_str().unwrap().to_owned());
        }
    }
}

/// The old names in `text`, each with its line. `file` decides whether the phone system may be named.
fn in_text(file: &str, text: &str) -> Vec<(usize, &'static str)> {
    let phone = NAME_THE_PHONE_SYSTEM.contains(&file);
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut lower = line.to_lowercase();
        if phone {
            lower = lower.replace(PHONE_SYSTEM, "");
        }
        found.extend(ANY_CASE.iter().filter(|w| lower.contains(**w)).map(|w| (n + 1, *w)));
        found.extend(AS_WRITTEN.iter().filter(|w| line.contains(**w)).map(|w| (n + 1, *w)));
    }
    found
}

/// The old names in a file's path.
fn in_name(file: &str) -> Vec<&'static str> {
    let lower = file.to_lowercase();
    let name = file.rsplit('/').next().unwrap();
    let any_case = ANY_CASE.iter().filter(|w| lower.contains(**w));
    any_case.chain(IN_A_FILE_NAME.iter().filter(|w| name.contains(**w))).copied().collect()
}

/// What is wrong with the files given, each with its text, or none for a file that is not text:
/// an old name in a file name or in a text.
fn wrong(files: &[(String, Option<String>)]) -> Vec<String> {
    let mut wrong = Vec::new();
    for (file, text) in files {
        wrong.extend(in_name(file).iter().map(|w| format!("{file}: {w} in the file name")));
        let found = in_text(file, text.as_deref().unwrap_or_default());
        wrong.extend(found.iter().map(|(line, w)| format!("{file}:{line}: {w}")));
    }
    wrong
}

/// Seen failing with an old name in a comment, in a string, in a preset, in a page and in a file name.
#[test]
fn no_old_name_is_left() {
    let root = root();
    let mut paths: Vec<String> = FILES.map(String::from).to_vec();
    for (folder, least) in FOLDERS {
        let before = paths.len();
        walk(&root.join(folder), &root, &mut paths);
        let read = paths.len() - before;
        assert!(read >= least, "{folder} holds {read} files, under the {least} expected");
    }
    paths.retain(|p| p != THIS_FILE);
    paths.sort();
    let files: Vec<(String, Option<String>)> = paths
        .into_iter()
        .map(|p| {
            let bytes = std::fs::read(root.join(&p)).unwrap_or_else(|e| panic!("{p}: {e}"));
            (p, String::from_utf8(bytes).ok())
        })
        .collect();
    let texts = files.iter().filter(|(_, t)| t.is_some()).count();
    assert!(texts >= 900, "{texts} of the files read as text");
    for file in NAME_THE_PHONE_SYSTEM {
        let text = files.iter().find(|(f, _)| f == file).and_then(|(_, t)| t.as_deref()).unwrap_or_default();
        assert!(text.to_lowercase().contains(PHONE_SYSTEM), "{file} no longer names the phone system, take it off the list");
    }
    let wrong = wrong(&files);
    assert!(wrong.is_empty(), "{} old names:\n{}", wrong.len(), wrong.join("\n"));
}

/// Each rule on a small file of its own: the words in any case, the ones read as written, file
/// names, and the phone system only where it is named.
#[test]
fn each_kind_of_old_name_is_found() {
    let one = |file: &str, text: &str| wrong(&[(file.into(), Some(text.into()))]);
    assert_eq!(one("a.rs", "fine\n// the Droid voice\n"), ["a.rs:2: droid"]);
    for word in AS_WRITTEN {
        assert_eq!(one("a.rs", &format!("x {word} y")), [format!("a.rs:1: {word}")]);
    }
    assert_eq!(one("a.rs", "a \"fair\" aid, StageMode::Aim"), ["a.rs:1: StageMode::Ai"], "a longer word that starts the same is caught too");
    assert_eq!(one("pics/stage_ai_idle.png", ""), ["pics/stage_ai_idle.png: _ai_ in the file name"]);
    assert_eq!(one("pics/stage_ai.png", ""), ["pics/stage_ai.png: _ai. in the file name"]);
    assert_eq!(one("pics/Wintermute.png", ""), ["pics/Wintermute.png: wintermute in the file name"]);
    assert_eq!(one("Cargo.lock", "name = \"android-activity\""), [""; 0]);
    assert_eq!(one("Cargo.lock", "name = \"android and droid\""), ["Cargo.lock:1: droid"]);
    assert_eq!(one("a.rs", "android"), ["a.rs:1: droid"]);
    assert_eq!(one("docs/a.md", "a droid"), ["docs/a.md:1: droid"]);
    assert_eq!(one("docs/a.md", "a robot"), [""; 0]);
}
