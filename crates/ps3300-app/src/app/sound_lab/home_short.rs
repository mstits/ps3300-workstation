//! Paths as the pages show them: the home folder is `~`, so that its name is not on screen. The whole path
//! stays in the hover text and in the log, and what opens a file goes by the whole path.
use std::path::MAIN_SEPARATOR as SLASH;

/// The home folder with the separator after it. None when there is none to shorten.
fn home() -> Option<String> {
    let home = std::env::home_dir()?;
    let home = home.to_str()?.trim_end_matches(SLASH);
    (!home.is_empty()).then(|| format!("{home}{SLASH}"))
}

/// A path that was copied can stand in quotes.
fn unquoted(path: &str) -> (&str, &str) {
    path.strip_prefix('"').map_or(("", path), |rest| ("\"", rest))
}

fn shorten(path: &str, home: &str) -> String {
    let (quote, rest) = unquoted(path);
    rest.strip_prefix(home).map_or_else(|| path.to_owned(), |rest| format!("{quote}~{SLASH}{rest}"))
}

fn lengthen(path: &str, home: &str) -> String {
    let (quote, rest) = unquoted(path);
    let inside = rest.strip_prefix('~').and_then(|rest| rest.strip_prefix(SLASH));
    inside.map_or_else(|| path.to_owned(), |rest| format!("{quote}{home}{rest}"))
}

fn shorten_in(text: &str, home: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (at, _) in text.match_indices(home) {
        // After a letter or a separator it is the middle of another path.
        let inside = text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == SLASH);
        if !inside {
            out.push_str(&text[from..at]);
            out.push('~');
            out.push(SLASH);
            from = at + home.len();
        }
    }
    out.push_str(&text[from..]);
    out
}

fn each_line(paths: &str, change: impl Fn(&str) -> String) -> String {
    paths.split('\n').map(change).collect::<Vec<_>>().join("\n")
}

/// Paths, one a line, as they are shown.
pub(super) fn shown(paths: &str) -> String {
    home().map_or_else(|| paths.to_owned(), |home| each_line(paths, |line| shorten(line, &home)))
}

/// The whole paths behind what [`shown`] gave, or behind what a person typed.
pub(super) fn whole(typed: &str) -> String {
    home().map_or_else(|| typed.to_owned(), |home| each_line(typed, |line| lengthen(line, &home)))
}

/// A sentence that can have a path in it, as it is shown.
pub(super) fn in_words(text: &str) -> String {
    home().map_or_else(|| text.to_owned(), |home| shorten_in(text, &home))
}

/// `text` in `color`, with the whole of it on hover when a path in it was shortened.
pub(super) fn label(ui: &mut super::Ui, color: Option<super::Color32>, text: &str) {
    let short = in_words(text);
    let words = super::RichText::new(&short);
    let label = ui.label(if let Some(color) = color { words.color(color) } else { words });
    if short != text {
        label.on_hover_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_in_the_home_folder_is_shortened_and_comes_back_whole() {
        let home = "/Users/someone/";
        for (whole, short) in [
            ("/Users/someone/Music/Glass tap.wav", "~/Music/Glass tap.wav"),
            ("\"/Users/someone/Glass tap.wav\"", "\"~/Glass tap.wav\""),
            ("/Users/someone/", "~/"),
            // Not in it, and not yet known to be.
            ("/Users/someone", "/Users/someone"),
            ("/Users/someone else/a.wav", "/Users/someone else/a.wav"),
            ("/Volumes/Takes/Users/someone/a.wav", "/Volumes/Takes/Users/someone/a.wav"),
            ("../corpus/a.wav", "../corpus/a.wav"),
            ("~old/a.wav", "~old/a.wav"),
            ("", ""),
        ] {
            assert_eq!(shorten(whole, home), short);
            assert_eq!(lengthen(short, home), whole);
        }
    }

    #[test]
    fn every_path_in_a_sentence_is_shortened() {
        let home = "/Users/someone/";
        assert_eq!(
            shorten_in("/Users/someone/a.wav: gone; its backup is /Users/someone/b/c.syx", home),
            "~/a.wav: gone; its backup is ~/b/c.syx"
        );
        assert_eq!(shorten_in("/Volumes/T/Users/someone/a.wav: gone", home), "/Volumes/T/Users/someone/a.wav: gone");
    }

    #[test]
    fn a_list_keeps_its_lines() {
        let home = home().expect("a home folder");
        let whole_list = format!("{home}a.wav\n/tmp/b.wav\n{home}c.wav\n");
        let short = shown(&whole_list);
        assert_eq!(short, format!("~{SLASH}a.wav\n/tmp/b.wav\n~{SLASH}c.wav\n"));
        assert_eq!(whole(&short), whole_list);
    }
}
