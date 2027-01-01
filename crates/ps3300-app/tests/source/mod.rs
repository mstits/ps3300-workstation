//! Rust source as the tests that read it need it: what runs, with comments, tests and, where they
//! would mislead, the contents of string literals left out.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Every Rust file under `dir`, at any depth, in order.
pub fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    entries
        .into_iter()
        .flat_map(|p| match p.is_dir() {
            true => rust_files(&p),
            false => Vec::from_iter(p.extension().is_some_and(|x| x == "rs").then_some(p)),
        })
        .collect()
}

/// The modules in files of their own that `src` declares for its tests alone.
pub fn test_modules(src: &str) -> BTreeSet<&str> {
    fn declared(code: &str) -> BTreeSet<&str> {
        let declared = code.lines().filter(|l| !l.trim_start().starts_with("//")).filter_map(|l| l.trim_end().strip_suffix(';')?.rsplit_once("mod "));
        declared.map(|(_, name)| name).filter(|name| name.chars().all(is_name)).collect()
    }
    let bare = running(src).bare;
    let runs = declared(&bare);
    declared(src).into_iter().filter(|name| !runs.contains(name)).collect()
}

/// One file's code that runs. What is left out stands as spaces, so a place in `code` is the same
/// place in `bare` and in the file, and line breaks stay.
#[derive(Debug, Clone, Default)]
pub struct Running {
    /// Without comments and test-only items.
    pub code: String,
    /// `code` with the inside of every string and character literal blank too.
    pub bare: String,
}

/// `src` without its comments, every `#[cfg(test)]` item, a test module or any other, and every
/// `#[test]` that stands outside one.
pub fn running(src: &str) -> Running {
    let (mut code, mut bare) = without_comments(src);
    for mark in ["#[cfg(test)]", "#[test]"] {
        let mut from = 0;
        while let Some(at) = find(&bare, mark, from) {
            let end = item_end(&bare, at);
            blank(&mut code, at, end);
            blank(&mut bare, at, end);
            from = end;
        }
    }
    let text = |bytes| String::from_utf8(bytes).expect("whole characters were blanked");
    Running { code: text(code), bare: text(bare) }
}

/// Every place in `code` where the method `name` is called on something: the place of its dot, and
/// the name the call is made on, without the brackets of a call.
pub fn method_calls<'a>(code: &'a str, name: &str) -> Vec<(usize, &'a str)> {
    let call = format!("{name}(");
    code.match_indices(&call)
        .map(|(at, _)| code[..at].trim_end())
        .filter(|before| before.ends_with('.'))
        .map(|before| {
            let on = before[..before.len() - 1].trim_end();
            let on = on.strip_suffix("()").unwrap_or(on);
            (before.len() - 1, &on[on.rfind(|c: char| !is_name(c)).map_or(0, |i| i + 1)..])
        })
        .collect()
}

/// The string literals the call that opens at `open`, just after its bracket, begins with.
pub fn leading_literals(file: &Running, open: usize) -> Vec<&str> {
    let (mut at, mut found) = (open, Vec::new());
    loop {
        at += file.bare[at..].len() - file.bare[at..].trim_start().len();
        // A blanked literal has no quote inside, so the next quote closes it.
        let Some(len) = file.bare[at..].strip_prefix('"').and_then(|rest| rest.find('"')) else { return found };
        found.push(&file.code[at + 1..at + 1 + len]);
        at += len + 2;
        at += file.bare[at..].len() - file.bare[at..].trim_start().len();
        if !file.bare[at..].starts_with(',') {
            return found;
        }
        at += 1;
    }
}

/// The public methods of `ty` in `bare`, those that take `self` in any form: what a holder of one
/// can call. A function without it is called by the type's name.
pub fn public_methods(bare: &str, ty: &str) -> Vec<String> {
    let opens = format!("\nimpl {ty} {{\n");
    let blocks = bare.split(&opens).skip(1).map(|rest| rest.split_once("\n}").map_or(rest, |(block, _)| block));
    let mut found = Vec::new();
    for block in blocks {
        for (at, _) in block.match_indices("\n    pub ").chain(block.starts_with("    pub ").then_some((0, ""))) {
            let item = block[at..].trim_start().trim_start_matches("pub ");
            let Some((words, rest)) = item.split_once("fn ") else { continue };
            if !words.split_whitespace().all(|w| ["async", "const", "unsafe"].contains(&w)) {
                continue;
            }
            let name = &rest[..rest.find(|c: char| !is_name(c)).unwrap_or(rest.len())];
            let signature = rest.split('{').next().unwrap_or(rest);
            if signature.split(|c: char| !is_name(c)).any(|word| word == "self") {
                found.push(name.to_string());
            }
        }
    }
    found
}

pub fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn find(text: &[u8], what: &str, from: usize) -> Option<usize> {
    text[from..].windows(what.len()).position(|w| w == what.as_bytes()).map(|i| from + i)
}

fn blank(text: &mut [u8], from: usize, to: usize) {
    text[from..to].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
}

/// `src` with its comments blank, and the same with its literals blank too.
fn without_comments(src: &str) -> (Vec<u8>, Vec<u8>) {
    let s = src.as_bytes();
    let (mut code, mut bare) = (s.to_vec(), s.to_vec());
    let name = |i: usize| s.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let mut at = 0;
    while at < s.len() {
        if s[at..].starts_with(b"//") {
            let end = find(s, "\n", at).unwrap_or(s.len());
            blank(&mut code, at, end);
            blank(&mut bare, at, end);
            at = end;
        } else if s[at..].starts_with(b"/*") {
            let (mut depth, mut end) = (1, at + 2);
            while depth > 0 && end < s.len() {
                let step = match &s[end..] {
                    [b'/', b'*', ..] => 1,
                    [b'*', b'/', ..] => -1,
                    _ => 0,
                };
                depth += step;
                end += if step == 0 { 1 } else { 2 };
            }
            let end = end.min(s.len());
            blank(&mut code, at, end);
            blank(&mut bare, at, end);
            at = end;
        } else if s[at] == b'r' && (at == 0 || !name(at - 1) || (matches!(s[at - 1], b'b' | b'c') && (at < 2 || !name(at - 2)))) {
            // A raw string: r, some hashes, a quote. Anything else is a name that begins with r.
            let hashes = s[at + 1..].iter().take_while(|b| **b == b'#').count();
            let open = at + 1 + hashes;
            if s.get(open) == Some(&b'"') {
                let close = find(s, &format!("\"{}", "#".repeat(hashes)), open + 1).unwrap_or(s.len());
                blank(&mut bare, open + 1, close);
                at = close + 1 + hashes;
            } else {
                at += 1;
            }
        } else if s[at] == b'"' {
            let close = closing(s, at + 1, b'"');
            blank(&mut bare, at + 1, close);
            at = close + 1;
        } else if s[at] == b'\'' {
            // A character, or else a lifetime, which has no closing quote.
            let len = src[at + 1..].chars().next().map_or(1, char::len_utf8);
            if s.get(at + 1) == Some(&b'\\') || s.get(at + 1 + len) == Some(&b'\'') {
                let close = closing(s, at + 1, b'\'');
                blank(&mut bare, at + 1, close);
                at = close + 1;
            } else {
                at += 1;
            }
        } else {
            at += 1;
        }
    }
    (code, bare)
}

/// Where the literal whose inside begins at `at` closes with `quote`.
fn closing(s: &[u8], mut at: usize, quote: u8) -> usize {
    while at < s.len() && s[at] != quote {
        at += if s[at] == b'\\' { 2 } else { 1 };
    }
    at.min(s.len())
}

/// Where the item whose first attribute stands at `at` ends: past its `;`, its closing brace, or
/// the comma after a field, an arm or a value. A type's own commas are not told from that last
/// one, so the rest of a field such as `m: Map<A, B>` stays.
fn item_end(bare: &[u8], mut at: usize) -> usize {
    let after = |at: usize, word: usize| at + word + bare[at + word..].iter().take_while(|b| b.is_ascii_whitespace()).count();
    let word = |at: usize| bare[at..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
    while bare[at..].starts_with(b"#[") {
        let mut depth = 0;
        while at < bare.len() {
            depth += i32::from(bare[at] == b'[') - i32::from(bare[at] == b']');
            at += 1;
            if depth == 0 && bare[at - 1] == b']' {
                break;
            }
        }
        at = after(at, 0);
    }
    if word(at) == 3 && bare[at..].starts_with(b"pub") {
        at = after(at, 3);
        if bare.get(at) == Some(&b'(') {
            at = find(bare, ")", at).map_or(bare.len(), |close| after(close, 1));
        }
    }
    let first = &bare[at..at + word(at)];
    let next = after(at, first.len());
    let second = &bare[next..next + word(next)];
    let is_fn = [&b"fn"[..], b"unsafe", b"async", b"extern"].contains(&second);
    // `use a::{b};` and `let x = A { b };` go on past a brace, and a function's commas are its own.
    let to_semicolon = [&b"use"[..], b"let", b"static", b"type"].contains(&first) || (first == b"const" && !is_fn);
    let to_brace = [&b"fn"[..], b"unsafe", b"async", b"extern", b"impl", b"mod", b"struct", b"enum", b"trait", b"union"].contains(&first) || is_fn;
    let mut depth = 0;
    while at < bare.len() {
        let c = bare[at];
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            // The brace of what the item stands in: a last field with no comma ends here.
            b')' | b']' | b'}' if depth == 0 => return at,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        at += 1;
        if depth == 0 && (c == b';' || (c == b'}' && !to_semicolon) || (c == b',' && !to_semicolon && !to_brace)) {
            return at;
        }
    }
    at
}
