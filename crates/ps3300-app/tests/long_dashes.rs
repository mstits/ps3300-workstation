//! The project's own text holds no em dash and no en dash. `vendor/` and `THIRD-PARTY-NOTICES` are
//! other people's text and are not read.

use std::path::{Path, PathBuf};

/// Each folder read, and the fewest files it may hold. Fewer means the folder moved and the test
/// reads nothing there.
const FOLDERS: [(&str, usize); 10] = [
    (".githooks", 1),
    (".github", 5),
    ("assets", 3),
    ("corpus", 5),
    ("crates", 1000),
    ("docs", 60),
    ("driver", 5),
    ("presets", 74),
    ("reference", 25),
    ("scripts", 150),
];

/// The files read beside the folders.
const FILES: [&str; 10] = [
    ".gitignore",
    "CHANGELOG.md",
    "CODE_OF_CONDUCT.md",
    "CONTRIBUTING.md",
    "Cargo.lock",
    "Cargo.toml",
    "LICENSE",
    "README.md",
    "SECURITY.md",
    "SUPPORT.md",
];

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

/// Each long dash in `text`, as the file, the line and the kind of dash.
fn dashes(file: &str, text: &str) -> Vec<String> {
    let kinds = [('\u{2014}', "em dash"), ('\u{2013}', "en dash")];
    let lines = text.lines().enumerate();
    lines.flat_map(|(n, line)| kinds.iter().filter(move |(c, _)| line.contains(*c)).map(move |(_, kind)| format!("{file}:{}: {kind}", n + 1))).collect()
}

/// Seen failing with a dash put back in a code comment, in a script's message, in a preset's JSON
/// and in a page under docs, one at a time.
#[test]
fn the_project_s_own_text_has_no_long_dash() {
    let root = root();
    let mut paths: Vec<String> = FILES.map(String::from).to_vec();
    for (folder, least) in FOLDERS {
        let before = paths.len();
        walk(&root.join(folder), &root, &mut paths);
        let read = paths.len() - before;
        assert!(read >= least, "{folder} holds {read} files, under the {least} expected");
    }
    paths.sort();
    let (mut texts, mut wrong) = (0, Vec::new());
    for path in &paths {
        let bytes = std::fs::read(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        // Pictures, sounds and arrays are not text.
        if let Ok(text) = String::from_utf8(bytes) {
            texts += 1;
            wrong.extend(dashes(path, &text));
        }
    }
    assert!(texts >= 750, "{texts} of the files read as text");
    assert!(wrong.is_empty(), "{} lines with a long dash:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn both_dashes_are_found() {
    assert_eq!(dashes("a.rs", "fine - here\n0\u{2013}127\nso \u{2014} not\n"), ["a.rs:2: en dash", "a.rs:3: em dash"]);
}
