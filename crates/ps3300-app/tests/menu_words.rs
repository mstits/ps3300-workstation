//! A page that sends a player to **Macros > Something** names an item that menu has, and the
//! Macros table in docs/gui.md has a row for each item, in the menu's order. Both are read from the
//! sources, so an item renamed in `tools_menu` (app.rs) shows here. The input the synth is heard at
//! has one name too, on every page and in every string.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The items of the Macros menu, in order.
fn items() -> Vec<String> {
    const MAKERS: [&str; 4] = ["ui.button(\"", "RichText::new(\"", "Button::new(\"", "toggle_value(&mut self.link_panels, \""];
    let source = read(&root().join("crates/ps3300-app/src/app.rs"));
    let menu = source.split_once("fn tools_menu(").expect("the menu").1;
    let menu = menu.split_once("\n    }\n").expect("its end").0;
    let item = |line: &str| Some(MAKERS.iter().find_map(|m| line.split_once(m))?.1.split_once('"')?.0.to_owned());
    menu.lines().filter_map(item).collect()
}

/// Whether `rest`, what follows "Macros > " on a page, begins with `item`. A page may leave out the
/// three dots that say an item opens a window.
fn names(rest: &str, item: &str) -> bool {
    rest.strip_prefix(item.trim_end_matches('…')).is_some_and(|after| !after.starts_with(char::is_alphanumeric))
}

#[test]
fn every_macro_a_page_names_is_in_the_menu() {
    let items = items();
    assert!(items.len() > 10, "{items:?}");
    let pages = ["docs", "docs/tools"].into_iter().flat_map(|dir| std::fs::read_dir(root().join(dir)).unwrap()).map(|e| e.unwrap().path());
    let mut wrong = Vec::new();
    for page in pages.filter(|p| p.extension().is_some_and(|e| e == "md")).chain([root().join("README.md")]) {
        let text = read(&page);
        for arrow in ["Macros > ", "Macros → "] {
            for (at, _) in text.match_indices(arrow) {
                let rest = &text[at + arrow.len()..];
                if !items.iter().any(|i| names(rest, i)) {
                    wrong.push(format!("{}: Macros > {}", page.file_name().unwrap().display(), rest.chars().take(24).collect::<String>()));
                }
            }
        }
    }
    assert_eq!(wrong, [""; 0], "the menu has {items:?}");
}

#[test]
fn the_macros_table_has_the_menu_s_items() {
    let page = read(&root().join("docs/gui.md"));
    let table = page.split_once("\n### Macros\n").expect("the section").1.split_once("\n## ").expect("its end").0;
    let rows: Vec<&str> = table.lines().filter_map(|l| Some(l.strip_prefix("| ")?.split_once(" |")?.0)).skip_while(|cell| *cell != ":---").skip(1).collect();
    assert_eq!(rows, items());
}

/// The files under `dir`, however deep, that end in `ext`.
fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let inside = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())).map(|e| e.unwrap().path());
    inside.flat_map(|path| if path.is_dir() { files(&path, ext) } else { Vec::from_iter(path.extension().is_some_and(|e| e == ext).then_some(path)) }).collect()
}

/// Settings calls it "Synth audio input", and a sentence says "the synth input". The name it had
/// before sent a player to look for something that no page has.
#[test]
fn the_synth_input_goes_by_one_name() {
    let settings = read(&root().join("crates/ps3300-app/src/app/settings_ui.rs"));
    assert!(settings.contains("(Role::Synth, \"Synth audio input\","), "Settings calls it something else now");
    // Finder leaves a file of its own in each folder it shows.
    let crates = std::fs::read_dir(root().join("crates")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).map(|p| p.join("src"));
    let read_by_a_person = crates.flat_map(|dir| files(&dir, "rs")).chain(files(&root().join("docs"), "md")).chain([root().join("README.md")]);
    let mut wrong = Vec::new();
    for path in read_by_a_person {
        // A name can stand over the end of a line. Comments are for whoever changes the code.
        let words = read(&path).lines().filter(|l| !l.trim_start().starts_with("//")).flat_map(|l| l.trim_end_matches('\\').split_whitespace().map(str::to_lowercase)).collect::<Vec<_>>().join(" ");
        for before in ["synth return", "synth's return", "synth’s return", "audio return"] {
            let found = words.match_indices(before).map(|(at, _)| &words[at..]).filter(|w| !w[before.len()..].starts_with(char::is_alphanumeric));
            wrong.extend(found.map(|w| format!("{}: {}", path.display(), w.chars().take(50).collect::<String>())));
        }
    }
    assert_eq!(wrong, [""; 0], "it is the synth input, and the setting is Synth audio input");
}
