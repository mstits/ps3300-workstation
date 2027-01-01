//! Every phrase the app carries says what made it, down to a program in this repository that draws
//! its sound from numbers. A phrase planned from any other recording does not ship.

use std::path::{Path, PathBuf};

use ps3300_core::phrase::{PHRASE_EXTENSION, PhraseFile};

/// The programs that make a sound out of nothing but numbers. The planner is none: it reads a recording.
const SOURCES: [&str; 2] = ["scripts/speech_source", "crates/ps3300-core/examples/one_breath.rs"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// What a line of the score at `path` gives for `header`, without the words after a #.
fn header(path: &Path, header: &str) -> String {
    let score = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let value = score.lines().find_map(|line| line.strip_prefix(header).filter(|rest| rest.starts_with(' ')));
    value.unwrap_or_else(|| panic!("{} has no line {header:?}", path.display())).trim().to_owned()
}

/// Why `file` may not ship, or nothing.
fn fault(file: &PhraseFile) -> Option<String> {
    let made_by = &file.made_by;
    let first = made_by.split(',').next().unwrap_or_default();
    if !SOURCES.contains(&first) {
        return Some(format!("it starts at {first:?}, which makes no sound of its own in this repository: {made_by:?}"));
    }
    let named: Vec<&str> = made_by.split_whitespace().map(|word| word.trim_end_matches([',', ')'])).filter(|word| word.contains('/')).collect();
    if let Some(gone) = named.iter().find(|path| !root().join(path).exists()) {
        return Some(format!("{gone} is not in this repository: {made_by:?}"));
    }
    if first != SOURCES[0] {
        return None;
    }
    let Some(score) = named.iter().find(|path| path.ends_with(".score")) else {
        return Some(format!("it names no score: {made_by:?}"));
    };
    let score = root().join(score);
    if !made_by.contains(&format!(" with seed {} ", header(&score, "seed"))) {
        return Some(format!("the seed is not the score's: {made_by:?}"));
    }
    (file.says != header(&score, "says")).then(|| format!("it says {:?}, which is not what its score says", file.says))
}

#[test]
fn every_shipped_phrase_starts_at_a_source_in_this_repository() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/phrases");
    let mut names = Vec::new();
    let mut faults = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().strip_suffix(PHRASE_EXTENSION).expect("only phrase files lie here").to_owned();
        let file: PhraseFile = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        faults.extend(fault(&file).map(|why| format!("{name}: {why}")));
        names.push(name);
    }
    names.sort_unstable();
    assert_eq!(names, ["Black cat", "Breath", "Fresh bread", "Row your boat", "Wash the cup"]);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}
