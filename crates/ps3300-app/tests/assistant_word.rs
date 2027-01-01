//! A program that plays through the local server is an "assistant" in the window and in what the
//! tools say of themselves. This reads every string literal of the window's code that runs, and
//! every text a client is given about the tools, and fails on "agent" as a word.
//!
//! Not read: comments, tests, and the lines written to the log. Also not read: what a tool answers
//! when it is called, and the texts the other crates hand to the window.

use std::path::{Path, PathBuf};

use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::knowledge::acoustic_guide;
use ps3300_mcp::server::ToolProfile;
use serde_json::Value;

#[allow(dead_code, reason = "the parity test reads more of it")]
mod source;
use source::{Running, is_name, running, rust_files, test_modules};

/// Phrases that keep the word, as (place, phrase, why). One that is gone fails until it is taken off.
const ALLOWED: &[(&str, &str, &str)] = &[
    ("tool search_patch", "screen or agent", "the value of the strategy argument, in the list of its values"),
    ("tool search_chain", "screen or agent", "the value of the strategy argument, in the list of its values"),
    ("tool search_propose", "strategy agent","the value of search_patch's strategy argument"),
    ("guide search_patch", "agent measures the batches you send", "the value of the strategy argument, beside what it does"),
    ("guide search_propose", "strategy agent", "the value of search_patch's strategy argument"),
    ("guide Closed-loop search", "`agent` waits for batches", "the value of the strategy argument, beside what it does"),
];

/// Places that still say it, as (place, the file the words stand in). A place mended comes off the
/// list, and the test fails until it does, so the list ends empty.
const WAITING: &[(&str, &str)] = &[];

/// A text and the place it stands in.
type Said = (String, String);

/// Where "agent" or "agents" stands in `text` as a word of its own, in any case.
fn found(text: &str) -> Vec<usize> {
    let low = text.to_ascii_lowercase();
    low.match_indices("agent")
        .filter(|(at, word)| {
            let after = &low[at + word.len()..];
            let after = after.strip_prefix('s').unwrap_or(after);
            !low[..*at].ends_with(is_name) && !after.starts_with(is_name)
        })
        .map(|(at, _)| at)
        .collect()
}

/// What a literal says, from what stands between its quotes in the source: each escape is read as what
/// it writes, so that the n of a line break is no letter before the next word.
fn unescaped(literal: &str) -> String {
    let (mut said, mut rest) = (String::new(), literal);
    while let Some((before, escape)) = rest.split_once('\\') {
        said.push_str(before);
        let after = escape.get(1..).unwrap_or_default();
        let (code, next) = match escape.as_bytes().first() {
            // The source goes on in its next line, and the string where that line's first letter stands.
            Some(b'\n') => (None, after.trim_start()),
            Some(b'x') => (Some(&after[..2]), &after[2..]),
            Some(b'u') => after.strip_prefix('{').and_then(|a| a.split_once('}')).map(|(code, next)| (Some(code), next)).unwrap(),
            other => {
                said.extend(other.map(|c| match c {
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'0' => '\0',
                    c => char::from(*c),
                }));
                (None, after)
            }
        };
        said.extend(code.map(|c| u32::from_str_radix(&c.replace('_', ""), 16).ok().and_then(char::from_u32).unwrap()));
        rest = next;
    }
    said + rest
}

/// What the string literals of `file` say, but those in a line for the log.
fn literals(file: &Running) -> Vec<String> {
    let mut log = Vec::new();
    for (at, _) in file.bare.match_indices("tracing::") {
        let name = file.bare[at + "tracing::".len()..].find(|c| !is_name(c)).map_or(file.bare.len(), |n| at + "tracing::".len() + n);
        if file.bare[name..].starts_with("!(") {
            let mut depth = 0;
            let end = file.bare[name..].find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                c == ')' && depth == 0
            });
            log.push(at..end.map_or(file.bare.len(), |n| name + n));
        }
    }
    // The inside of each literal is blank in `bare`, so the quotes stand in pairs.
    let quotes: Vec<usize> = file.bare.match_indices('"').map(|(at, _)| at).collect();
    assert!(quotes.len().is_multiple_of(2), "a literal has no end");
    let shown = quotes.chunks(2).filter(|q| !log.iter().any(|l| l.contains(&q[0])));
    shown
        .map(|q| {
            let inside = &file.code[q[0] + 1..q[1]];
            // A raw literal has an r or a hash before its quote, and no escapes.
            if file.bare[..q[0]].ends_with(['r', '#']) { inside.to_owned() } else { unescaped(inside) }
        })
        .collect()
}

/// Every string literal that runs in the window's crate, by its file under `src/`.
fn window() -> Vec<Said> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files: Vec<(PathBuf, String)> = rust_files(&src).into_iter().map(|p| (p.clone(), std::fs::read_to_string(p).unwrap())).collect();
    let tests: Vec<PathBuf> = files
        .iter()
        .flat_map(|(path, text)| {
            let beside = if path.ends_with("main.rs") { src.clone() } else { path.with_extension("") };
            test_modules(text).into_iter().map(move |m| beside.join(m))
        })
        .collect();
    let runs = files.iter().filter(|(path, _)| !tests.iter().any(|t| path.with_extension("").starts_with(t)));
    runs.flat_map(|(path, text)| {
        let place = path.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
        literals(&running(text)).into_iter().map(|l| (place.clone(), l)).collect::<Vec<_>>()
    })
    .collect()
}

/// Every `description` and `title` in `value`, at any depth. A field of that name holds a schema and
/// no text.
fn described(value: &Value, texts: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (name, inside) in fields {
                match inside {
                    Value::String(text) if name == "description" || name == "title" => texts.push(text.clone()),
                    _ => described(inside, texts),
                }
            }
        }
        Value::Array(all) => all.iter().for_each(|v| described(v, texts)),
        _ => {}
    }
}

/// What a client is given about the tools: each tool's description and its arguments', the guide by
/// its headings, and the instructions of both tool lists.
fn tools() -> Vec<Said> {
    let mut said = Vec::new();
    for tool in Ps3300McpServer::tool_definitions() {
        let mut texts = Vec::new();
        described(&serde_json::to_value(&tool).unwrap(), &mut texts);
        // The list points at a type that another tool has too. Here each tool has its own.
        described(&Value::Object((*Ps3300McpServer::full_input_schema(&tool.name).unwrap()).clone()), &mut texts);
        said.extend(texts.into_iter().map(|t| (format!("tool {}", tool.name), t)));
    }
    let mut heading = String::new();
    for line in acoustic_guide().lines() {
        if line.starts_with('#') {
            heading = line.trim_start_matches(['#', ' ']).to_owned();
        }
        said.push((format!("guide {heading}"), line.to_owned()));
    }
    said.extend([ToolProfile::All, ToolProfile::Core].map(|p| (format!("instructions {}", p.name()), p.instructions())));
    said
}

/// What is wrong with `said`: the word where no list has it, and a row of a list that nothing needs.
fn wrong(said: &[Said], allowed: &[(&str, &str, &str)], waiting: &[(&str, &str)]) -> Vec<String> {
    let mut wrong = Vec::new();
    let (mut kept, mut waits) = (vec![false; allowed.len()], vec![false; waiting.len()]);
    for (place, text) in said {
        let mut text = text.clone();
        for ((_, phrase, _), kept) in allowed.iter().zip(&mut kept).filter(|((at, _, _), _)| at == place) {
            *kept |= text.contains(phrase);
            text = text.replace(phrase, "");
        }
        let Some(&at) = found(&text).first() else { continue };
        if let Some(i) = waiting.iter().position(|(p, _)| p == place) {
            waits[i] = true;
            continue;
        }
        let from = text[..at].char_indices().rev().nth(30).map_or(0, |(i, _)| i);
        wrong.push(format!("{place}: {}", text[from..].chars().take(80).collect::<String>()));
    }
    wrong.extend(allowed.iter().zip(kept).filter(|(_, kept)| !kept).map(|((at, phrase, _), _)| format!("{at}: {phrase:?} is gone, take it off ALLOWED")));
    wrong.extend(waiting.iter().zip(waits).filter(|(_, waits)| !waits).map(|((at, file), _)| format!("{at}: {file} no longer says it, take it off WAITING")));
    wrong
}

/// Seen failing with "An agent started this pulse" put back on the Pulse page.
#[test]
fn a_program_that_plays_through_the_server_is_an_assistant() {
    let (window, tools) = (window(), tools());
    // Fewer means that the walk lost its way and reads nothing.
    assert!(window.len() > 5_000 && tools.len() > 1_000, "{} strings, {} texts of tools", window.len(), tools.len());
    assert!(window.iter().any(|(place, text)| place == "app/settings_ui.rs" && text == "Assistant port"), "Settings is not read");
    let wrong = wrong(&[window, tools].concat(), ALLOWED, WAITING);
    assert!(wrong.is_empty(), "say assistant:\n{}", wrong.join("\n"));
}

/// The word is found in any case and number and in no longer word, a literal is read where it runs and
/// is shown, and a row of either list that nothing needs fails.
#[test]
fn each_way_to_say_it_is_found() {
    for text in ["an agent", "AGENT IDEA", "Agents'", "the agent's port", "agent"] {
        assert_eq!(found(text).len(), 1, "{text}");
    }
    for text in ["an assistant", "agentic", "reagent", "agent_input", "user_agent"] {
        assert!(found(text).is_empty(), "{text}");
    }

    let file = running(
        "// \"comment\"\nfn a() { b(\"one\"); tracing::warn!(\"log {}\", c(\"in it\")); d(r#\"t\"wo\"#, '\"'); }\n\
         #[cfg(test)]\nmod tests { const T: &str = \"test\"; }\n",
    );
    assert_eq!(literals(&file), ["one", "t\"wo"]);
    // Seen failing with the literals read as they stand in the source: every escape was still there.
    let after_an_escape = running(
        r##"fn a() { b("Stop.\nAgent", "1\tagent", "\u{2014}agent", "\x41gent", "an \
            agent"); c("re\
            agent", r"\nagent", r#"\nagent"#, "\\nagent", "say \"yes\""); }"##,
    );
    let said = literals(&after_an_escape);
    assert_eq!(said, ["Stop.\nAgent", "1\tagent", "\u{2014}agent", "Agent", "an agent", "reagent", r"\nagent", r"\nagent", r"\nagent", "say \"yes\""]);
    assert_eq!(said.iter().map(|text| found(text).len()).collect::<Vec<_>>(), [1, 1, 1, 1, 1, 0, 0, 0, 0, 0]);

    let mut texts = Vec::new();
    described(&serde_json::json!({ "description": "a", "enum": ["no"], "properties": { "title": { "description": "b" } } }), &mut texts);
    texts.sort();
    assert_eq!(texts, ["a", "b"]);

    let one = |text: &str, allowed: &[(&str, &str, &str)], waiting: &[(&str, &str)]| wrong(&[("x".into(), text.into())], allowed, waiting);
    let phrase = [("x", "strategy agent", "a value")];
    assert_eq!(one("an agent plays", &[], &[]), ["x: an agent plays"]);
    assert_eq!(one("strategy agent", &phrase, &[]), [""; 0]);
    assert_eq!(one("an agent, strategy agent", &phrase, &[]), ["x: an agent, "]);
    assert_eq!(one("fine", &phrase, &[]), ["x: \"strategy agent\" is gone, take it off ALLOWED"]);
    assert_eq!(one("an agent", &[], &[("x", "x.rs")]), [""; 0]);
    assert_eq!(one("fine", &[], &[("x", "x.rs")]), ["x: x.rs no longer says it, take it off WAITING"]);
}
