//! What the pages say that the tree can answer.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(page: &str) -> String {
    std::fs::read_to_string(root().join(page)).unwrap_or_else(|e| panic!("{page}: {e}"))
}

/// The list item of `page` that holds `words`, on one line.
fn item(page: &str, words: &str) -> String {
    let text = read(page).replace("\r\n", "\n").replace("\n  ", " ");
    text.lines().find(|l| l.starts_with("- ") && l.contains(words)).unwrap_or_else(|| panic!("{page} has no item with {words:?}")).to_owned()
}

/// The number a factory preset's file name starts with: two digits and an underscore, as .gitignore has it.
fn factory_number(file: &str) -> Option<usize> {
    let (number, _) = file.strip_suffix(".json")?.split_once('_')?;
    (number.len() == 2 && number.bytes().all(|b| b.is_ascii_digit())).then(|| number.parse().ok())?
}

/// The factory presets as their files have them, by number. An app run from a checkout saves the person's
/// own presets in the same folder, and those are left out.
fn presets() -> Vec<(usize, serde_json::Value)> {
    let mut all: Vec<_> = std::fs::read_dir(root().join("presets"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter_map(|p| Some((factory_number(p.file_name()?.to_str()?)?, p)))
        .map(|(number, p)| (number, serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap()))
        .collect();
    all.sort_by_key(|(n, _)| *n);
    all
}

/// Seen failing with any number before the underscore taken, as for 808_Kick.
#[test]
fn a_preset_the_person_saved_is_no_factory_preset() {
    assert_eq!(factory_number("01_Pure_Filtered_Sine.ps3300.json"), Some(1));
    for saved in ["my_sound.json", "My_Pad.ps3300.json", "808_Kick.ps3300.json", "7_Up.ps3300.json", "Pad.json", "01_Pure_Filtered_Sine.ps3300.json.bak"] {
        assert_eq!(factory_number(saved), None, "{saved}");
    }
}

/// Seen failing with 71 in docs/architecture.md, and with docs/README.md as it was: it gave the number in
/// other words, so no count was read there.
#[test]
fn a_page_that_counts_the_factory_presets_counts_the_files() {
    let files = presets().len();
    let mut wrong = Vec::new();
    for (page, counts) in [("README.md", false), ("docs/README.md", true), ("docs/presets.md", true), ("docs/architecture.md", true)] {
        let text = read(page);
        let says: Vec<usize> = text
            .match_indices(" factory presets")
            .filter_map(|(at, _)| text[..at].rsplit(|c: char| c.is_whitespace()).next()?.parse().ok())
            .collect();
        if counts && says.is_empty() {
            wrong.push(format!("{page} gives no count"));
        }
        wrong.extend(says.iter().filter(|n| **n != files).map(|n| format!("{page} says {n}")));
    }
    assert_eq!(wrong, [""; 0], "presets/ holds {files}");
}

/// The tables of docs/presets.md name every factory preset by the name and the kind its file has, and no
/// other, and count each category. Seen failing with the page as it was, with retired names and rows.
#[test]
fn the_presets_page_lists_the_files() {
    let text = read("docs/presets.md");
    let cells: Vec<Vec<&str>> = text.lines().filter(|l| l.starts_with("| ")).map(|l| l.trim_matches('|').split('|').map(str::trim).collect()).collect();
    let listed: Vec<String> =
        cells.iter().filter(|r| r.len() == 4 && r[0].parse::<usize>().is_ok()).map(|r| format!("{} {} {}", r[0], r[1], r[2])).collect();
    let files: Vec<String> = presets()
        .iter()
        .map(|(n, p)| format!("{n} {} {}", p["name"].as_str().unwrap(), if p["trajectory"].is_object() { "Gesture" } else { "Patch" }))
        .collect();
    assert_eq!(listed, files);

    let mut counts = std::collections::BTreeMap::new();
    for (_, p) in presets() {
        *counts.entry(p["category"].as_str().unwrap().to_owned()).or_insert(0) += 1;
    }
    let said: std::collections::BTreeMap<String, usize> = cells
        .iter()
        .filter(|r| r.len() == 4 && r[0].parse::<usize>().is_err())
        .flat_map(|r| [(r[0], r[1]), (r[2], r[3])])
        .filter_map(|(c, n)| Some((c.to_owned(), n.parse().ok()?)))
        .collect();
    assert_eq!(said, counts);
}

/// Each example call that names a preset, or a tag to list by, finds one. Seen failing with "jump" and
/// "nes", as they were.
#[test]
fn the_preset_examples_on_the_pages_find_a_preset() {
    let (mut read_in, mut lost) = (0, Vec::new());
    for page in ["docs/presets.md", "docs/tools/patches-and-presets.md"] {
        for line in read(page).lines().filter(|l| l.starts_with('{') && l.ends_with('}')) {
            let Ok(call) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let call = call.as_object().unwrap();
            let found = if call.contains_key("tag") {
                presets().iter().any(|(_, p)| {
                    p["tags"].as_array().unwrap().contains(&call["tag"]) && call.get("category").is_none_or(|c| *c == p["category"])
                })
            } else if call.len() == 1 && call.contains_key("name") {
                let name = call["name"].as_str().unwrap().to_lowercase();
                presets().iter().filter(|(_, p)| p["name"].as_str().unwrap().to_lowercase().contains(&name)).count() == 1
            } else {
                continue;
            };
            read_in += 1;
            if !found {
                lost.push(format!("{page}: {line}"));
            }
        }
    }
    assert!(read_in >= 5, "the examples were read: {read_in}");
    assert_eq!(lost, [""; 0]);
}

/// The step that has the synth heard is done in the window, with a button that Set up draws. Seen failing
/// with the command in it, as it was.
#[test]
fn getting_started_needs_no_terminal_to_hear_the_synth() {
    let text = read("docs/getting-started.md").replace("\r\n", "\n");
    let step = text.split("\n## ").find(|s| s.starts_with("3. Patch the audio")).expect("the step is there");
    assert!(!step.contains("```") && !step.contains("cargo "), "{step}");
    let button = "Check the sound";
    assert!(step.contains(&format!("**{button}**")), "{step}");
    assert!(read("crates/ps3300-mcp/src/heard.rs").contains(&format!("NAME: &str = \"{button}\"")), "the button has another name");
    assert!(read("crates/ps3300-app/src/app/setup_ui.rs").contains("heard_return::button("), "Set up does not draw it");
}

/// A performance holds the path of the recording it came from, as a test in ps3300-mcp has it. Seen
/// failing with the name and the words alone given, as it was.
#[test]
fn the_guide_says_that_a_performance_holds_the_path_of_a_recording() {
    let guide = item("docs/player-guide.md", "**What others can read:**");
    assert!(guide.contains("A performance") && guide.contains("the path of the recording") && guide.contains("`take`"), "{guide}");
}

/// The manifest of a session keeps the arguments of a call as they were sent, and says so on its own
/// page. Seen failing with nothing but the performance said to name the recording, as it was.
#[test]
fn the_two_reference_pages_agree_on_where_a_path_is_kept() {
    assert!(read("docs/tools/sessions.md").replace('\n', " ").contains("so they can hold the path of a file you named"));
    let reference = item("docs/tools/voice-and-stage.md", "keeps the path of its WAV");
    assert!(reference.contains("`take`") && reference.contains("(sessions.md#record-a-session) can hold the path too"), "{reference}");
}
