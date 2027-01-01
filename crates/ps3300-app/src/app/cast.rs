//! The characters Chirp's keys can perform, as the window lists them: the built-in ones, then
//! those learn_character keeps in the characters folder, each with its syllable count. Stage's
//! CHANGE button beside CHIRP's character opens the list (`Cast`).
//!
//! The folder is looked at again once `LOOK` has passed, and a file is read again only when its
//! size or its time of change moved, so a character learned while the window is open shows
//! within that time and a frame reads no file otherwise. One whose file is gone leaves the list;
//! a setting that still names it is shown as chirp, in the warning colour, with why.

use std::time::{Duration, Instant, SystemTime};

use ps3300_core::character;
use ps3300_core::learned::{self, Held, Store};
use ps3300_core::settings::DEFAULT_STAGE_CHARACTER;

/// How long a look at the characters folder stands.
const LOOK: Duration = Duration::from_secs(1);

/// What a character is, for the hover text of its button and its name.
pub const HINT: &str = "Each character has its own syllables and rules for how they follow one another. Hold a key to hear Chirp \
     perform a phrase. Chirp, Bright, Low and Bramble are built in. To add one from your own WAV files, connect an assistant and ask it to learn a character from them.";

/// One character in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub built_in: bool,
    /// How many syllables it has, or why its file does not load.
    pub syllables: Result<usize, String>,
    pub description: String,
}

/// A file as last seen: when it changed and its size. `None` for a built-in character.
type Stamp = Option<(Option<SystemTime>, u64)>;

/// The characters there are, read from `store` and kept between frames.
pub struct Cast {
    store: Option<Store>,
    rows: Vec<Row>,
    stamps: Vec<(String, Stamp)>,
    looked: Option<Instant>,
}

impl Cast {
    /// The list over `store`; with `None` only the built-in characters.
    pub fn new(store: Option<Store>) -> Self {
        Self { store, rows: Vec::new(), stamps: Vec::new(), looked: None }
    }

    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// The characters there are at `now`, built-in ones first.
    pub fn rows(&mut self, now: Instant) -> &[Row] {
        if self.looked.is_none_or(|t| now.saturating_duration_since(t) >= LOOK) {
            self.looked = Some(now);
            self.look();
        }
        &self.rows
    }

    fn look(&mut self) {
        let store = self.store.as_ref();
        let stamps: Vec<(String, Stamp)> = learned::names(store)
            .into_iter()
            .map(|name| {
                let file = store
                    .filter(|_| learned::check_name(&name).is_ok())
                    .and_then(|s| std::fs::metadata(s.dir().join(format!("{name}.json"))).ok());
                let stamp = file.map(|m| (m.modified().ok(), m.len()));
                (name, stamp)
            })
            .collect();
        if stamps == self.stamps {
            return;
        }
        self.rows = stamps
            .iter()
            .map(|(name, _)| match learned::find(name, store) {
                Ok(held) => Row {
                    name: name.clone(),
                    built_in: matches!(held, Held::BuiltIn(_)),
                    syllables: Ok(held.character.syllables.len()),
                    description: held.character.description.clone(),
                },
                Err(why) => Row { name: name.clone(), built_in: false, syllables: Err(why), description: String::new() },
            })
            .collect();
        self.stamps = stamps;
    }
}

/// Match [`learned::find`] without reading a file each frame. Even an unreadable exact
/// match takes priority over an alias so the picker can explain the fallback.
pub fn resolve<'a>(rows: &'a [Row], name: &str) -> Option<&'a Row> {
    rows.iter().find(|r| r.name == name).or_else(|| {
        let canonical = character::canonical(name)?;
        rows.iter().find(|r| r.built_in && r.name == canonical)
    })
}

/// Why `name` is not played, if it is not: no character of that name is listed, or its file
/// does not load. Chirp then plays the built-in one.
pub fn gone(rows: &[Row], name: &str) -> Option<String> {
    match resolve(rows, name) {
        Some(Row { syllables: Ok(_), .. }) => None,
        Some(Row { syllables: Err(why), .. }) => Some(format!("{why}, so Chirp plays {DEFAULT_STAGE_CHARACTER}")),
        None => Some(format!("{name} is not in the characters folder any more, so Chirp plays {DEFAULT_STAGE_CHARACTER}")),
    }
}

/// What a character is described as and how many syllables it has, or why it is not loaded.
pub fn about(row: &Row) -> String {
    match &row.syllables {
        Ok(n) if row.description.is_empty() => format!("{n} syllables"),
        Ok(n) => format!("{}. {n} syllables", row.description.trim_end_matches('.')),
        Err(why) => why.clone(),
    }
}

/// What plays while `name` is chosen, with its syllable count, and the hint for it: "chirp, not <name>"
/// for one that is gone, with why. The name comes last there, so that is what a narrow place cuts.
pub fn plays(rows: &[Row], name: &str) -> (String, String) {
    if let Some(why) = gone(rows, name) {
        return (format!("{DEFAULT_STAGE_CHARACTER}, not {name}"), format!("{why}. Pick another, or learn it again. {HINT}"));
    }
    let label = resolve(rows, name).and_then(|row| row.syllables.as_ref().ok().map(|n| format!("{} ({n})", row.name)));
    (label.unwrap_or_else(|| name.to_string()), HINT.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ps3300_core::character::Character;

    /// A store in a fresh folder named by `tag`, holding one character under each of `names`:
    /// the built-in chirp's first `syllables` syllables, under that name. It loads and performs
    /// as any learned character does.
    pub(crate) fn store_with(tag: &str, names: &[&str], syllables: usize) -> Store {
        let dir = ps3300_core::test_dir::fresh(&format!("cast-{tag}"));
        let store = Store::new(dir);
        for name in names {
            store.save(&short(name, syllables)).unwrap();
        }
        store
    }

    /// The built-in chirp cut to its first `syllables` syllables and called `name`: every class
    /// and context it keeps is one those syllables have.
    pub(crate) fn short(name: &str, syllables: usize) -> Character {
        let chirp = &character::chirp().character;
        let kept: Vec<_> = chirp.syllables.iter().take(syllables).cloned().collect();
        let has = |class: i32| class < 0 || kept.iter().any(|s| i32::from(s.c) == class);
        let next = chirp
            .next
            .iter()
            .filter(|n| n.ctx.iter().all(|c| has(*c)))
            .map(|n| character::Next { ctx: n.ctx.clone(), to: n.to.iter().copied().filter(|c| has(*c)).collect() })
            .filter(|n| !n.to.is_empty())
            .collect();
        Character { name: name.into(), description: format!("The first {syllables} syllables of chirp."), syllables: kept, next, ..chirp.clone() }
    }

    /// The help says what the player does and names no tool. Seen failing with the older sentence, which
    /// named one.
    #[test]
    fn the_character_help_names_no_tool() {
        assert!(HINT.contains("from your own WAV files, connect an assistant and ask it"), "{HINT}");
        assert!(!HINT.contains('_'), "{HINT}");
    }

    #[test]
    fn aliases_display_the_performed_character_and_respect_a_matching_file() {
        let store = store_with("aliases", &["bright"], 40);
        let mut cast = Cast::new(Some(store.clone()));
        let t0 = Instant::now();
        let rows = cast.rows(t0);
        assert_eq!(plays(rows, "bright").0, "bright (40)");
        for (alias, name) in [("BRIGHT", "Bright"), ("LOW", "Low"), ("low", "Low")] {
            let count = character::named(name).unwrap().character.syllables.len();
            assert_eq!(gone(rows, alias), None);
            assert_eq!(plays(rows, alias).0, format!("{name} ({count})"));
        }
        let path = store.dir().join("bright.json");
        std::fs::write(&path, "{").unwrap();
        assert!(gone(cast.rows(t0 + LOOK), "bright").is_some_and(|why| why.contains("does not parse")));
        std::fs::remove_file(path).unwrap();
        let rows = cast.rows(t0 + LOOK * 2);
        assert_eq!(plays(rows, "bright"), plays(rows, "Bright"));
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    /// The list holds the built-in characters and what the folder keeps, with counts; a file that
    /// does not parse is listed with why; a removed one leaves at the next look, and a name that
    /// is gone reads as not played. Seen failing with `look` never reading the folder again once
    /// it had rows: the removed whale was still listed.
    #[test]
    fn the_list_follows_the_folder() {
        let store = store_with("follows", &["whale"], 40);
        std::fs::write(store.dir().join("otter.json"), "{").unwrap();
        let mut cast = Cast::new(Some(store.clone()));
        let t0 = Instant::now();
        let rows = cast.rows(t0).to_vec();
        assert_eq!(
            rows.iter().map(|r| (r.name.as_str(), r.built_in)).collect::<Vec<_>>(),
            [("chirp", true), ("Bright", true), ("Low", true), ("Bramble", true), ("otter", false), ("whale", false)]
        );
        for row in rows.iter().filter(|r| r.built_in) {
            assert_eq!(row.syllables, Ok(character::named(&row.name).unwrap().character.syllables.len()));
        }
        assert_eq!(rows[5].syllables, Ok(40));
        assert!(rows[4].syllables.as_ref().is_err_and(|e| e.contains("otter.json does not parse")), "{:?}", rows[4]);
        assert_eq!(gone(&rows, "whale"), None);
        assert!(gone(&rows, "otter").is_some_and(|w| w.contains("does not parse") && w.ends_with("so Chirp plays chirp")));
        assert_eq!(gone(&rows, "seal").as_deref(), Some("seal is not in the characters folder any more, so Chirp plays chirp"));
        std::fs::remove_file(store.dir().join("whale.json")).unwrap();
        assert_eq!(cast.rows(t0 + LOOK / 2).len(), rows.len(), "a look stands for its time");
        let rows = cast.rows(t0 + LOOK).to_vec();
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["chirp", "Bright", "Low", "Bramble", "otter"]);
        assert!(gone(&rows, "whale").is_some());
        assert_eq!(Cast::new(None).rows(t0).iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["chirp", "Bright", "Low", "Bramble"]);
        std::fs::remove_dir_all(store.dir()).unwrap();
    }
}
