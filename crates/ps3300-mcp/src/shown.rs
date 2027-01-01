//! What a session is shown of a file that somebody else named: the file's name. A path holds the
//! person's user name and the names of their folders, and every session can read the jobs, the status
//! and what replays a recorded session.
//!
//! The words around a path are free text, so nothing marks where a folder's name ends. Where that
//! cannot be told, the words after it go too: a message that says less is better than one that names
//! a folder.

use std::borrow::Cow;
use std::path::Path;

use serde_json::Value;

/// In place of a folder, whose own name says as much as the ones above it.
const A_FOLDER: &str = "a folder";

/// The name of the file at `path`.
pub(crate) fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(|| A_FOLDER.into(), |name| name.to_string_lossy().into_owned())
}

/// The files a message names: what the app reads and writes, and other recordings a person may hand it.
const ENDINGS: [&str; 21] = [
    "wav", "json", "jsonl", "mid", "midi", "syx", "png", "txt", "html", "csv", "lock", "part", "log", "toml", "aif", "aiff", "flac", "mp3",
    "m4a", "caf", "ogg",
];

/// What ends a name in a message for certain, where a space may be part of it.
const CLAUSES: [&str; 4] = [": ", "; ", ", ", ". "];

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

/// Whether a path may follow `c`.
fn opens(c: char) -> bool {
    c.is_whitespace() || is_quote(c) || "([{<=:,;|".contains(c)
}

fn is_ending(ext: &str) -> bool {
    ENDINGS.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// Whether `name` is a file's whole name.
fn is_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && is_ending(ext))
}

/// Whether `text`, which follows a slash, starts with a file's name. A space ends the name only where
/// no other slash follows (`last`): before one it is in the name of a folder.
fn starts_with_a_file(text: &str, last: bool) -> bool {
    text.match_indices('.').filter(|&(i, _)| i > 0).take_while(|&(i, _)| !CLAUSES.iter().any(|c| text[..i].contains(c))).any(|(i, _)| {
        let after = &text[i + 1..];
        let (ext, after) = after.split_at(after.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(after.len()));
        let over = after.trim_end_matches(['.', ':', ',', ';']).is_empty() || after.starts_with(char::is_whitespace);
        let clause = CLAUSES.iter().any(|c| after.starts_with(c)) || after.starts_with([')', ']', '}', '>', '"', '\'', '`']);
        is_ending(ext) && (clause || (last && over))
    })
}

/// Where the quote `q` that opened just before `from` closes on that line. One inside a name (Ann's
/// songs) or escaped closes nothing.
fn closing(text: &str, from: usize, q: char) -> Option<usize> {
    let line = text[from..].lines().next().unwrap_or_default();
    let closes = |&(i, _): &(usize, &str)| !line[..i].ends_with('\\') && !line[i + 1..].starts_with(char::is_alphanumeric);
    line.match_indices(q).find(closes).map(|(i, _)| from + i)
}

/// Whether a path with a folder in it starts at `i`: "/Users/..." and "~/...", or in quotes also
/// "songs/take.wav". Not the slash of "48/96", "ps3300://live/patch" or "/health".
fn starts(text: &str, i: usize) -> bool {
    let (before, rest) = text.split_at(i);
    let open = before.chars().next_back();
    if !(open.is_none_or(opens) || before.ends_with("file://")) {
        return false;
    }
    if let Some(rest) = rest.strip_prefix('/') {
        return rest.split_once('/').is_some_and(|(first, _)| !first.is_empty() && !first.contains(opens));
    }
    if rest.starts_with("~/") {
        return true;
    }
    let quoted = open.filter(|&c| is_quote(c)).and_then(|q| closing(text, i, q)).map(|end| &text[i..end]);
    quoted.is_some_and(|name| name.contains('/') && !name.contains("://") && is_file(name))
}

fn next_start(text: &str, from: usize) -> Option<usize> {
    text[from..].char_indices().map(|(n, _)| from + n).find(|&i| starts(text, i))
}

/// What is shown of `path` and the words after it.
fn cut(path: &str) -> String {
    let after: Vec<&str> = path.match_indices('/').map(|(i, _)| &path[i + 1..]).collect();
    let last = after.last().copied().unwrap_or(path);
    let named = |text: &&&str| match text.find('/') {
        Some(slash) => starts_with_a_file(&text[..slash], false),
        None => starts_with_a_file(text, true),
    };
    if let Some(file) = after.iter().find(named) {
        return (*file).to_owned();
    }
    // The words go on after the last place that can end the folder's name, or not at all but for what
    // opens the next path.
    let bracket = last.rfind(')').filter(|_| !last.contains('('));
    let on = [last.rfind(": "), last.rfind("; "), bracket].into_iter().flatten().max();
    format!("{A_FOLDER}{}", &last[on.unwrap_or_else(|| last.trim_end_matches(opens).len())..])
}

/// `text` with each path in it cut down to the name of its file.
pub(crate) fn names_only(text: &str) -> Cow<'_, str> {
    let (mut out, mut from) = (String::new(), 0);
    while let Some(start) = next_start(text, from) {
        out.push_str(&text[from..start]);
        let quote = text[..start].chars().next_back().filter(|&c| is_quote(c)).and_then(|q| closing(text, start, q));
        from = match quote {
            Some(end) => {
                let name = text[start..end].rsplit('/').next().unwrap_or_default();
                out.push_str(if is_file(name) { name } else { A_FOLDER });
                end
            }
            None => {
                let line = text[start..].find('\n').map_or(text.len(), |n| start + n);
                let end = next_start(&text[..line], start + 1).unwrap_or(line);
                out.push_str(&cut(&text[start..end]));
                end
            }
        };
    }
    if from == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

/// [`names_only`] for every text in `v`.
pub(crate) fn names_only_in(v: &mut Value) {
    match v {
        Value::String(text) => {
            let cut = match names_only(text) {
                Cow::Owned(cut) => cut,
                Cow::Borrowed(_) => return,
            };
            *text = cut;
        }
        Value::Array(all) => all.iter_mut().for_each(names_only_in),
        Value::Object(all) => all.values_mut().for_each(names_only_in),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Folders of a person, and the words in them that may never come out.
    const HOME: &str = "/Users/ann.marlowe";
    const PRIVATE: [&str; 9] = ["ann", "marlowe", "Songs", "Dr", "Vo", "old", "tapes", "clients", "Big"];

    fn hides(text: &str) -> String {
        let shown = names_only(text).into_owned();
        for word in PRIVATE {
            let told = shown.split(|c: char| !c.is_alphanumeric()).any(|w| w == word);
            assert!(!told, "{word:?} is told: {text}\nshown as {shown}");
        }
        shown
    }

    /// The forms the app's own messages have, with a folder and a file of a person in them. Seen
    /// failing with the text shown as it is.
    #[test]
    fn a_message_names_the_file_and_no_folder() {
        for (text, shown) in [
            (format!("{HOME}/My Songs/take 3.wav"), "take 3.wav"),
            (format!("{HOME}/My Songs/take 3.wav: No such file or directory (os error 2)"), "take 3.wav: No such file or directory (os error 2)"),
            (format!("{HOME}/Dr. Vo/take.wav: Input/output error (os error 5)"), "take.wav: Input/output error (os error 5)"),
            (format!("{HOME}/Songs (old)/take (2).wav is not a file"), "take (2).wav is not a file"),
            (format!("{HOME}/v1.2 tapes/take.wav is 3 bytes; at most 9"), "take.wav is 3 bytes; at most 9"),
            (format!("reference \"{HOME}/Ann's Songs/a.wav\" is not a WAV"), "reference \"a.wav\" is not a WAV"),
            (format!("the take '{HOME}/Ann's Songs/a.wav' and `{HOME}/tapes/b.mid`."), "the take 'a.wav' and `b.mid`."),
            ("save_wav \"clients/Big/a.wav\" refused".into(), "save_wav \"a.wav\" refused"),
            (format!("copied {HOME}/Songs/a.wav to {HOME}/tapes/b.wav."), "copied a.wav to b.wav."),
            (format!("no samples reached {HOME}/Songs/.synth.wav.4242-0.part within 5 ms"), "no samples reached .synth.wav.4242-0.part within 5 ms"),
            (format!("line is taken in {HOME}/My Songs, and no file is replaced: these files get a number"), "line is taken in a folder: these files get a number"),
            (format!("the stems are kept in {HOME}/My Songs and the manifest was not finished: disk full"), "the stems are kept in a folder: disk full"),
            (format!("pid 42 (ps3300 --presets-dir {HOME}/My Songs) holds the lock {HOME}/tapes/midi.lock"), "pid 42 (ps3300 --presets-dir a folder) holds the lock midi.lock"),
            (format!("found {HOME}/Songs or {HOME}/tapes"), "found a folder a folder"),
            (format!("file://{HOME}/Songs/a.wav"), "file://a.wav"),
            ("~/Songs/a.wav".into(), "a.wav"),
            (format!("{HOME}/Songs/a.wav: broken\n{HOME}/tapes/b.wav: whole"), "a.wav: broken\nb.wav: whole"),
        ] {
            assert_eq!(hides(&text), shown, "{text}");
        }
        for folder in [HOME.to_string(), format!("{HOME}/Dr. Vo"), format!("{HOME}/Songs (old)"), format!("{HOME}/clients, Big"), format!("{HOME}/tapes/"), "~/Songs".into()] {
            for text in [folder.clone(), format!("{folder} is not a folder"), format!("\"{folder}\" is not a folder"), format!("{folder} could not be read (os error 13)")] {
                assert!(hides(&text).contains(A_FOLDER), "{text}");
            }
        }
    }

    /// The longest of them, as the code that refuses a save path writes it.
    #[test]
    fn a_refused_save_path_names_no_folder() {
        let jail = ps3300_core::save_jail::SaveJail::new("measure save_wav", Some(format!("{HOME}/tapes").into()), vec!["/Volumes/Big/Songs".into(), format!("{HOME}/clients").into()]);
        for asked in [format!("{HOME}/Songs/a.wav"), "clients/../a.wav".into(), format!("{HOME}/Songs/a.mp3")] {
            let said = jail.resolve(&asked).unwrap_err().to_string();
            assert!(said.contains(&format!("{HOME}/tapes")), "it names the folders to the session that asked: {said}");
            let shown = hides(&said);
            assert!(shown.starts_with("measure save_wav \"a.") && shown.contains("refused: "), "{shown}");
        }
    }

    /// What has a slash and is no path stays as it is. Seen failing with a path that starts at any
    /// slash after a space or a quote.
    #[test]
    fn a_slash_that_is_no_path_stays() {
        for text in [
            "48/96 kHz, LEFT/CENTER and 1/4",
            "read ps3300://takes/c253/a/audio.wav or \"ps3300://live/patch\"",
            "http://127.0.0.1:3300/mcp answered /health, then nothing / more",
            "\"and/or\" 'C/E'",
            "",
            "/",
            "//",
            "~",
        ] {
            assert!(matches!(names_only(text), Cow::Borrowed(_)), "{text} became {}", names_only(text));
        }
    }

    #[test]
    fn every_text_of_a_value_is_cut() {
        let mut v = json!({"saved": [{"saved_wav": format!("{HOME}/Songs/a.wav"), "seconds": 3.5}], "log": null, "left": format!("in {HOME}/Songs")});
        names_only_in(&mut v);
        assert_eq!(v, json!({"saved": [{"saved_wav": "a.wav", "seconds": 3.5}], "log": null, "left": "in a folder"}));
    }
}
