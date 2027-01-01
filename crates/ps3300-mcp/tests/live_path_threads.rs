//! The live path stays off the threaded frame loops.
//!
//! The whole-take frame loops run on scoped threads:
//! `analysis::map_in_order` runs a loop on up to `frame_threads` threads (every core of the
//! machine), and `Analyzer::analyze_note`, `Analyzer::centroid_track` and `voice::analyze` run
//! their frames through it. A live path that reached one would start threads inside a tick:
//! a policy run's loop ticks at `policy::TICK_HZ` (100 Hz) and the level guard's watch every
//! `guard::TICK` (20 ms). This test walks the calls out of the live entries and fails when one of
//! those four functions is reached:
//!
//! - `LiveVoice::read` and `LiveVoice::read_with_bands` (ps3300-audio `voice.rs`);
//! - `GuardWatch::arm` (ps3300-audio `guard.rs`), whose spawned closure is the guard's watch loop;
//! - `Ps3300McpServer::guard_sound_on` (ps3300-mcp `server.rs`), `arm`'s one caller, whose body
//!   holds the `keep_going` closure the watch runs every tick and the `on_stop` it runs on a trip;
//! - `run_blocking` (ps3300-mcp `policy_tools.rs`), a policy run's loop.
//!
//! The methods the language or std run where no call is written (a `Drop`, an operator, a
//! `Display`; see the last section) are walked as roots of their own, and fail the same way.
//!
//! # The walk
//!
//! Every `crates/*/src/**/*.rs` file is read at test time, so a merge that changes the entries or
//! the loops reruns this over the union. Each file is lexed (comments, strings and char literals
//! dropped) and every item under `#[cfg(test)]` is cut out, test module and test-only `mod x;`
//! files included. The file split the structural tests in `server.rs` use (at the first
//! `\n#[cfg(test)]`) would lose `engine.rs` from its line 716, a test-only enum ahead of the live
//! code that runs to its test module at line 3996, so this one cuts item by item.
//!
//! A call is followed by name, across crate boundaries, to the definitions it can name: those in
//! the calling function's crate and the workspace crates it depends on (`Cargo.toml`,
//! transitively, one renamed with `package = ".."` included), and the methods of trait impls
//! anywhere in the entry's crate and its dependencies (generic code can reach an impl in a crate
//! it does not depend on; it cannot reach an inherent method or a free function there). A
//! definition whose parameter count differs from the call's argument count is skipped: Rust has
//! no default or variadic arguments. The count skips a closure's parameters (`|a, b|`, `&|a, b|`,
//! `async |a, b|`), a turbofish and a qualified path's `<A as B<C, D>>`.
//! - `x.name(..)` goes to `x`'s type's method `name` when the type is known and has one: `self`
//!   in a method, or a local from `let x: T`, `let x = T { .. }` or `let x = T::f(..);` with a
//!   `T::f` written to return `Self` or `T`, from the end of that statement to the end of its
//!   block. A later binding of `x` in scope (an untyped `let`, a pattern of `if let`, `while
//!   let`, `for` or a match arm, a closure parameter) ends that type while it is in scope.
//!   Otherwise it goes to every method called `name`.
//! - `Type::name(..)` and `Self::name(..)` go to `name` in an impl or trait called `Type` (for
//!   `Self`, the impl's type, or in a trait's default method the trait) or called by a name a
//!   rename joins to `Type` (below): with `type Frames = Analyzer`, a method of an `impl Frames`
//!   is found from `Analyzer::name`. With none, a generic parameter that the calling function or
//!   its impl or trait declares (`Frames::new` in `fn f<Frames: X>`), and any name of one or two
//!   letters, goes to every method called `name`. Any other name goes to the methods called
//!   `name` that no impl ties to a named type: a trait's default method, and a method of an impl
//!   on its own generic parameter (`impl<T: X> Y for T`). A type outside the workspace
//!   (`Arc::new`, `Instant::now`) reaches only those.
//! - `module::name(..)` goes to free functions in a module called `module`, or to every free
//!   function called `name` when no module has that name, and to nothing when the path starts at
//!   a crate outside the workspace or a primitive type (`std::`, `tokio::`, any name in a
//!   `[dependencies]` table, `f32::`).
//! - `name(..)` and `name::<T>(..)`, and a bare `name` or `name::<T>` passed as an argument, go
//!   to the free function called `name` at the top level of the calling module, which a call
//!   reaches before a glob import (an explicit import of the same name does not compile), or else
//!   to every free function called `name`; and also to one nested in a function body that holds
//!   the call. One nested in another function, or in another module of the file, is not taken
//!   for it.
//! - A name a rename gives, anywhere in the workspace, goes to what it names as written and also
//!   to every name it leads to, through renames of renames: a function's name, or the type or
//!   module a path goes through. A rename is a `use .. as ..` (so a `pub use a::f as g` that
//!   other files call as `module::g`) or a `type Alias = ..;`, an impl's associated type
//!   included, which renames the last name at the top of each `+` term of its right side
//!   (`Analyzer` in `crate::analysis::Analyzer`, `Arc` in `Arc<Mutex<Hold>>`). A function pointer
//!   type renames nothing.
//!
//! The walk goes `DEPTH` calls deep from each root: 24. On the sources of 2026-12-31 every walk had
//! stopped growing by depth 23: `LiveVoice::read` and `read_with_bands` at 70 functions by depth
//! 8, `GuardWatch::arm` at 49 by 7, `run_blocking` at 2809 by 12, `guard_sound_on` at 1981 by 16,
//! and the deepest implicitly called method, `Desk::default` in `plan_tools.rs`, at 1117 by 23.
//! `every_walk_ends_within_the_depth` fails when one still grows at `DEPTH`, so the depth never
//! cuts a walk short unseen. What each walk reached, and each implicitly called method's walk
//! size and depth, is printed (run with `--nocapture`), and
//! `the_walk_crosses_into_the_readers_and_the_core_runner` holds it to functions known to be on
//! each path, so a walk that finds nothing fails.
//!
//! # Where a name-based walk stops being true
//!
//! It reads calls written in this workspace's source, by name. It does not see:
//! - a closure passed in from a function that is not walked. `keep_going` calls a `playing`
//!   closure written at each call of `guard_sound` or `guard_sound_on` (ten in the tool code at
//!   2583e13, such as `run_policy`'s `!lock_slot(&running).ended`). Walking those callers would
//!   walk each whole tool, not only its closure, so the `playing` closures go unread. A closure
//!   written inside a walked body is read as part of that body.
//! - a call through a trait object or a generic parameter into code the rules above do not lead
//!   to: `self.fft.process(..)` goes into rustfft, and no crate outside the workspace is walked;
//!   an impl in a crate the entry's crate does not depend on (ps3300-app) is not a candidate.
//! - a macro's expansion. A `macro_rules!` body (`param_table!`, `selector_enum!` in ps3300-core)
//!   is read as if it were code, its functions filed under their metavariables (`impl Default for
//!   $full` files `default` under `full`), so a call to a generated name reaches none of them.
//!   Derive and attribute macros (`#[tool]`) generate calls the source does not hold.
//! - a function stored in a field or a variable and called through it, unless its own name is
//!   written as a path, or alone between a `(` or `,` and a `)` or `,` (bare, with a turbofish,
//!   or behind `&`, `&&` or `&mut`). A name in an array (`[f]`), a struct field (`S { g: f }`)
//!   or after `=` (`let h = f;`) is not followed.
//! - a `T::f` whose written return type is not what it returns: the call goes to `T`'s method.
//! - a call no source writes. The language runs `Drop` at a scope's end and for each field of a
//!   value dropped, `Deref` on `*x` and on `x.f` through a smart pointer, `Index` on `x[i]`, the
//!   operator traits on `a + b` and the like, `Iterator::next` in a `for` loop and in std's
//!   adaptors, and `From` on `?`. Std and the format macros run `Display` and `Debug`, `PartialEq`,
//!   `Ord` and `Hash` in comparisons, sorts and maps, `FromIterator` in `collect`, `Default` in
//!   `unwrap_or_default`, and the like. The walk does not see these where they happen; it walks
//!   every method of an impl of one of those traits (`IMPLICIT`), in the entries' crates and the
//!   workspace crates they depend on, as a root of its own, and
//!   `no_implicitly_called_impl_reaches_a_threaded_frame_loop` fails when one reaches a loop,
//!   wherever it runs. At 443b852 there are 38: 16 `drop`, 17 `default` and 5 `fmt` (`Display`
//!   or `Debug`). Outside test code the workspace writes no operator, `Deref`, `Index`,
//!   `Iterator` or `From` impl. A derived impl has no source and is not a root: thiserror's
//!   `#[from]` derives two `From` impls, `PlayError` from `TrajectoryError` (ps3300-midi
//!   `engine.rs`) and `LibraryError::Refused` from `SaveRefused` (ps3300-core `preset.rs`), which
//!   only wrap the value, and a derived `Debug`, `Clone`, `Default` or `PartialEq` calls each
//!   field's impl, which is a root when it is written. Of the `Drop` impls, `LevelGuard` (made in
//!   `GuardWatch::arm`) and `ClearStage` (made in `run_blocking`) are written on these paths, and
//!   their walks reach no loop. `MicSwap` is not dropped on them: `run_policy_job` takes the
//!   replay out of the run before `run_blocking` gets it. A value dropped where its type is not
//!   written (a field, the last `Arc`) is covered by the same roots. An impl of a trait not in
//!   `IMPLICIT` that code outside the workspace calls (rmcp's `ServerHandler`) is the root of
//!   another path and is not walked.
//! - a dependency written as a table of its own (`[dependencies.name]`): the manifest read takes
//!   only `name = ..` lines. No manifest at 443b852 has one.
//! - a path through an associated type of a generic parameter (`T::Frames::new(..)`) when no
//!   workspace impl sets that type: it reaches only default and blanket methods, as any type
//!   outside the workspace does. One a workspace impl sets (`type Frames = Analyzer;`) is a
//!   rename and is followed.
//!
//! Where the walk is wider than the program, it errs toward more calls: a pattern binds every
//! lower-case name in it (a struct pattern's field names too) from the pattern's start, so an
//! `if let`'s own scrutinee already sees them, and a closure parameter is in scope to the end of
//! the bracket that holds the closure. Each can end a local's type early and send a call to every
//! method of the name. A rename is read from every file, not only the one that makes it, and two
//! names renamed to one (`type Slot = Arc<..>` and `type Searches = Arc<..>`) are one type to
//! `Type::name`. A local typed by an alias goes to every method of the name, unless an impl
//! written on the alias itself holds one. A function nested in the calling body is taken along
//! with the module's own of that name, though it shadows it. Code under a `cfg` other than `test`
//! is walked whether or not it is built.
//! Over-reach makes the test fail on a path the program cannot take; a failure prints the chain
//! of calls, so a false one can be read and the rule that let it through named.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Calls followed from each entry. A chain longer than this is not seen;
/// `every_walk_ends_within_the_depth` fails when one could be.
const DEPTH: usize = 24;

/// A function by (workspace-relative file, impl type, name).
type At = (&'static str, Option<&'static str>, &'static str);

/// Files as (workspace-relative path, text), or manifests as (crate, Cargo.toml text).
type Texts = Vec<(String, String)>;

/// The live entries. `guard_sound_on` is the one caller of `GuardWatch::arm`, and its body holds
/// the `keep_going` and `on_stop` closures the watch's thread runs.
const ENTRIES: [At; 5] = [
    ("crates/ps3300-audio/src/voice.rs", Some("LiveVoice"), "read"),
    ("crates/ps3300-audio/src/voice.rs", Some("LiveVoice"), "read_with_bands"),
    ("crates/ps3300-audio/src/guard.rs", Some("GuardWatch"), "arm"),
    ("crates/ps3300-mcp/src/policy_tools.rs", None, "run_blocking"),
    ("crates/ps3300-mcp/src/server.rs", Some("Ps3300McpServer"), "guard_sound_on"),
];

/// The threaded frame loops a live path must not reach.
const LOOPS: [At; 4] = [
    ("crates/ps3300-audio/src/analysis.rs", None, "map_in_order"),
    ("crates/ps3300-audio/src/analysis.rs", Some("Analyzer"), "analyze_note"),
    ("crates/ps3300-audio/src/analysis.rs", Some("Analyzer"), "centroid_track"),
    ("crates/ps3300-audio/src/voice.rs", None, "analyze"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    /// `::`
    Sep,
    Punct(char),
    /// A string, char or number literal.
    Lit,
}

fn ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn ident_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The end of a raw string (`r"..."`, `r#"..."#`, `br".."`, `cr".."`) starting at `i`, if one does.
fn raw_string_end(c: &[char], i: usize) -> Option<usize> {
    let mut k = i;
    if matches!(c.get(k), Some('b' | 'c')) {
        k += 1;
    }
    if c.get(k) != Some(&'r') {
        return None;
    }
    k += 1;
    let mut hashes = 0;
    while c.get(k) == Some(&'#') {
        hashes += 1;
        k += 1;
    }
    if c.get(k) != Some(&'"') {
        return None;
    }
    k += 1;
    while k < c.len() {
        if c[k] == '"' && (0..hashes).all(|h| c.get(k + 1 + h) == Some(&'#')) {
            return Some(k + 1 + hashes);
        }
        k += 1;
    }
    Some(k)
}

/// Rust source as tokens: comments, lifetimes and labels dropped, every literal one `Lit`.
fn lex(src: &str) -> Vec<Tok> {
    let c: Vec<char> = src.chars().collect();
    let at = |k: usize| c.get(k).copied().unwrap_or('\0');
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '/' && at(i + 1) == '/' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && at(i + 1) == '*' {
            let mut depth = 0usize;
            while i < c.len() {
                if c[i] == '/' && at(i + 1) == '*' {
                    depth += 1;
                    i += 2;
                } else if c[i] == '*' && at(i + 1) == '/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if let Some(end) = raw_string_end(&c, i) {
            out.push(Tok::Lit);
            i = end;
        } else if ch == '"' || (matches!(ch, 'b' | 'c') && at(i + 1) == '"') {
            i += if ch == '"' { 1 } else { 2 };
            while i < c.len() && c[i] != '"' {
                i += if c[i] == '\\' { 2 } else { 1 };
            }
            i += 1;
            out.push(Tok::Lit);
        } else if ch == '\'' || (ch == 'b' && at(i + 1) == '\'') {
            let q = if ch == '\'' { i } else { i + 1 };
            if at(q + 1) == '\\' {
                // An escaped char: the escape, then anything up to the closing quote ('\u{..}').
                let mut k = q + 3;
                while k < c.len() && c[k] != '\'' {
                    k += 1;
                }
                i = k + 1;
                out.push(Tok::Lit);
            } else if at(q + 2) == '\'' {
                i = q + 3;
                out.push(Tok::Lit);
            } else {
                // A lifetime or a label.
                i = q + 1;
                while i < c.len() && ident_char(c[i]) {
                    i += 1;
                }
            }
        } else if ch.is_ascii_digit() {
            while i < c.len() {
                let d = c[i];
                let exponent_sign = matches!(d, '+' | '-') && matches!(c[i - 1], 'e' | 'E') && at(i + 1).is_ascii_digit();
                if ident_char(d) || (d == '.' && at(i + 1).is_ascii_digit()) || exponent_sign {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(Tok::Lit);
        } else if ch == 'r' && at(i + 1) == '#' && ident_start(at(i + 2)) {
            let s = i + 2;
            i = s;
            while i < c.len() && ident_char(c[i]) {
                i += 1;
            }
            out.push(Tok::Ident(c[s..i].iter().collect()));
        } else if ident_start(ch) {
            let s = i;
            while i < c.len() && ident_char(c[i]) {
                i += 1;
            }
            out.push(Tok::Ident(c[s..i].iter().collect()));
        } else if ch == ':' && at(i + 1) == ':' {
            out.push(Tok::Sep);
            i += 2;
        } else {
            out.push(Tok::Punct(ch));
            i += 1;
        }
    }
    out
}

fn is(t: Option<&Tok>, p: char) -> bool {
    t == Some(&Tok::Punct(p))
}

fn ident(t: Option<&Tok>) -> Option<&str> {
    match t {
        Some(Tok::Ident(s)) => Some(s),
        _ => None,
    }
}

/// The index just past the bracket that closes the one at `open` (`(`, `[` or `{`).
fn close_of(t: &[Tok], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, tok) in t.iter().enumerate().skip(open) {
        match tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    t.len()
}

/// The index just past the `>` that closes the `<` at `open`; `->` and `=>` are not closers.
fn angle_end(t: &[Tok], open: usize) -> usize {
    let mut depth = 0usize;
    for k in open..t.len() {
        match &t[k] {
            Tok::Punct('<') => depth += 1,
            _ if closes_angle(t, k) => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            Tok::Punct('{' | ';') => return k,
            _ => {}
        }
    }
    t.len()
}

/// Whether the `>` at `k` closes an angle bracket: `->` and `=>` do not.
fn closes_angle(t: &[Tok], k: usize) -> bool {
    is(t.get(k), '>') && !(k > 0 && (is(t.get(k - 1), '-') || is(t.get(k - 1), '=')))
}

/// The number of items in the bracket at `open`, split at its top-level commas. A closure's
/// parameter list (`|a, b|`, `&|a, b|`, `async |a, b|`), a turbofish and a qualified path's
/// `<A as B<C, D>>` are skipped whole; with `generics` (a parameter list), so is every `<..>`.
fn arity(t: &[Tok], open: usize, generics: bool) -> usize {
    let end = close_of(t, open).saturating_sub(1);
    let (mut depth, mut count, mut item) = (0usize, 0usize, false);
    let mut k = open + 1;
    while k < end {
        match &t[k] {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => depth = depth.saturating_sub(1),
            Tok::Punct('<') if generics => depth += 1,
            _ if generics && closes_angle(t, k) => depth = depth.saturating_sub(1),
            Tok::Sep if is(t.get(k + 1), '<') => {
                k = angle_end(t, k + 1);
                item = true;
                continue;
            }
            Tok::Punct('|') if depth == 0 && opens_closure(t, k) => {
                k = (k + 1..end).find(|&j| is(t.get(j), '|')).map_or(end, |j| j + 1);
                item = true;
                continue;
            }
            Tok::Punct('<') if depth == 0 && operand_starts(t, k) => {
                k = angle_end(t, k);
                item = true;
                continue;
            }
            Tok::Punct(',') if depth == 0 => {
                count += 1;
                item = false;
                k += 1;
                continue;
            }
            _ => {}
        }
        item = true;
        k += 1;
    }
    count + usize::from(item)
}

/// Where the item starting at `from` ends: past its `;` or `,`, or past the `}` of its first
/// block, or before a bracket it did not open.
fn item_end(t: &[Tok], from: usize) -> usize {
    let mut depth = 0usize;
    for (k, tok) in t.iter().enumerate().skip(from) {
        match tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(c @ (')' | ']' | '}')) => {
                if depth == 0 {
                    return k;
                }
                depth -= 1;
                if depth == 0 && *c == '}' {
                    return k + 1;
                }
            }
            Tok::Punct(';' | ',') if depth == 0 => return k + 1,
            _ => {}
        }
    }
    t.len()
}

fn is_cfg_test(t: &[Tok], i: usize) -> bool {
    let want = [Tok::Punct('#'), Tok::Punct('['), Tok::Ident("cfg".into()), Tok::Punct('('), Tok::Ident("test".into()), Tok::Punct(')'), Tok::Punct(']')];
    t.get(i..i + want.len()) == Some(&want[..])
}

/// `t` without the items under `#[cfg(test)]`, and the names of the `#[cfg(test)] mod name;`
/// files it declares.
fn drop_test_items(t: &[Tok]) -> (Vec<Tok>, Vec<String>) {
    let (mut out, mut test_mods) = (Vec::with_capacity(t.len()), Vec::new());
    let mut i = 0;
    while i < t.len() {
        if !is_cfg_test(t, i) {
            out.push(t[i].clone());
            i += 1;
            continue;
        }
        let mut k = i;
        while is(t.get(k), '#') && is(t.get(k + 1), '[') {
            k = close_of(t, k + 1);
        }
        let mut m = k;
        if ident(t.get(m)) == Some("pub") {
            m += 1;
            if is(t.get(m), '(') {
                m = close_of(t, m);
            }
        }
        if let (Some("mod"), Some(name)) = (ident(t.get(m)), ident(t.get(m + 1)))
            && is(t.get(m + 2), ';')
        {
            test_mods.push(name.to_string());
        }
        i = item_end(t, k);
    }
    (out, test_mods)
}

const KEYWORDS: [&str; 37] = [
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static",
    "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
];

/// The name an impl header gives, from the tokens between `impl` and `{`: (self type, trait).
fn impl_names(h: &[Tok]) -> (Option<String>, Option<String>) {
    let start = if is(h.first(), '<') { angle_end(h, 0) } else { 0 };
    let h = &h[start.min(h.len())..];
    let h = &h[..h.iter().position(|t| ident(Some(t)) == Some("where")).unwrap_or(h.len())];
    let mut depth = 0i32;
    let mut split = None;
    for (k, tok) in h.iter().enumerate() {
        match tok {
            Tok::Punct('<' | '(' | '[') => depth += 1,
            Tok::Punct('>') if !is(k.checked_sub(1).and_then(|p| h.get(p)), '-') => depth -= 1,
            Tok::Punct(')' | ']') => depth -= 1,
            Tok::Ident(s) if s == "for" && depth == 0 => split = Some(k),
            _ => {}
        }
    }
    match split {
        Some(k) => (last_type_name(&h[k + 1..]), last_type_name(&h[..k])),
        None => (last_type_name(h), None),
    }
}

/// The names the `<..>` at `open` declares, if one is there: the name each top-level item starts
/// with (`T` in `T: Copy`, `N` in `const N: usize`). Lifetimes are already gone.
fn generic_params(t: &[Tok], open: usize) -> Vec<String> {
    if !is(t.get(open), '<') {
        return Vec::new();
    }
    let end = angle_end(t, open).saturating_sub(1);
    let mut depth = 0i32;
    let mut out = Vec::new();
    for k in open + 1..end {
        match &t[k] {
            Tok::Punct('<' | '(' | '[') => depth += 1,
            Tok::Punct(')' | ']') => depth -= 1,
            _ if closes_angle(t, k) => depth -= 1,
            Tok::Ident(s) if depth == 0 && s != "const" && (k == open + 1 || is(t.get(k - 1), ',') || ident(t.get(k - 1)) == Some("const")) => out.push(s.clone()),
            _ => {}
        }
    }
    out
}

/// The last name at the top level of a type path: `Foo` in `&mut a::Foo<T>`.
fn last_type_name(h: &[Tok]) -> Option<String> {
    let mut depth = 0i32;
    let mut last = None;
    for (k, tok) in h.iter().enumerate() {
        match tok {
            Tok::Punct('<' | '(' | '[') => depth += 1,
            Tok::Punct('>') if !is(k.checked_sub(1).and_then(|p| h.get(p)), '-') => depth -= 1,
            Tok::Punct(')' | ']') => depth -= 1,
            Tok::Ident(s) if depth == 0 && !KEYWORDS.contains(&s.as_str()) => last = Some(s.clone()),
            _ => {}
        }
    }
    last
}

/// A function with a body.
#[derive(Clone, Debug)]
struct Def {
    krate: String,
    /// Workspace-relative path.
    file: String,
    file_ix: usize,
    module: Vec<String>,
    /// The impl's self type, for a method in an impl block.
    owner: Option<String>,
    /// The impl's trait, or the trait a default method is written in.
    trait_name: Option<String>,
    /// In an impl or trait block, so called with `.name(..)` or `Type::name(..)`.
    method: bool,
    /// Takes `self`, so `.name(..)` can call it.
    has_self: bool,
    /// Parameters other than `self`.
    params: usize,
    /// The return type's tokens.
    ret: Vec<Tok>,
    /// The generic parameters it declares and its impl's or trait's.
    generics: Vec<String>,
    /// The body of the function it is written in, for a function nested in one.
    in_fn: Option<Range<usize>>,
    name: String,
    body: Range<usize>,
}

impl Def {
    /// Whether a call with `args` arguments can be this function: `.name(..)` passes no `self`
    /// (`dot`), `Type::name(..)` passes it first when the function takes one. Rust has no
    /// default or variadic arguments, so a count that differs rules the function out.
    fn takes(&self, args: Option<usize>, dot: bool) -> bool {
        match args {
            None => true,
            Some(n) if dot => self.has_self && self.params == n,
            Some(n) => self.params + usize::from(self.has_self) == n,
        }
    }

    fn label(&self) -> String {
        let owner = self.owner.as_deref().or(self.trait_name.as_deref()).map_or(String::new(), |o| format!("{o}::"));
        format!("{} {}{}", self.file.trim_start_matches("crates/"), owner, self.name)
    }
}

#[derive(Clone)]
struct Ctx {
    module: Vec<String>,
    owner: Option<String>,
    trait_name: Option<String>,
    method: bool,
    /// The enclosing impl's or trait's generic parameters.
    generics: Vec<String>,
    /// The body of the enclosing function, inside one.
    in_fn: Option<Range<usize>>,
}

/// Whether the token before `i` lets an item start at `i`.
fn item_position(t: &[Tok], i: usize) -> bool {
    match i.checked_sub(1).map(|p| &t[p]) {
        None => true,
        Some(Tok::Punct('}' | ';' | '{' | ']')) => true,
        Some(Tok::Ident(s)) => s == "unsafe" || s == "pub" || s == "default",
        Some(Tok::Punct(')')) => true,
        _ => false,
    }
}

/// Every function with a body in `range` of `t`, into `defs`.
fn scan(t: &[Tok], range: Range<usize>, ctx: &Ctx, file: (&str, &str, usize), defs: &mut Vec<Def>) {
    let (krate, path, file_ix) = file;
    let mut i = range.start;
    while i < range.end {
        let word = ident(t.get(i));
        if word == Some("fn")
            && let Some(name) = ident(t.get(i + 1))
        {
            let mut k = i + 2;
            let mut depth = 0usize;
            let mut body = None;
            while k < range.end {
                match &t[k] {
                    Tok::Punct('(' | '[') => depth += 1,
                    Tok::Punct(')' | ']') => depth = depth.saturating_sub(1),
                    Tok::Punct('{') if depth == 0 => {
                        body = Some(k);
                        break;
                    }
                    Tok::Punct(';') if depth == 0 => break,
                    _ => {}
                }
                k += 1;
            }
            let Some(open) = body else {
                i = k + 1;
                continue;
            };
            let end = close_of(t, open);
            let paren = if is(t.get(i + 2), '<') { angle_end(t, i + 2) } else { i + 2 };
            let (has_self, params, ret) = if is(t.get(paren), '(') {
                let n = arity(t, paren, true);
                let shut = close_of(t, paren);
                let first = (paren + 1..shut).take_while(|&j| !is(t.get(j), ',')).any(|j| ident(t.get(j)) == Some("self"));
                let ret = if is(t.get(shut), '-') && is(t.get(shut + 1), '>') {
                    t[shut + 2..open].iter().take_while(|x| ident(Some(x)) != Some("where")).cloned().collect()
                } else {
                    Vec::new()
                };
                (first, n - usize::from(first), ret)
            } else {
                (false, 0, Vec::new())
            };
            defs.push(Def {
                krate: krate.to_string(),
                file: path.to_string(),
                file_ix,
                module: ctx.module.clone(),
                owner: ctx.owner.clone(),
                trait_name: ctx.trait_name.clone(),
                method: ctx.method,
                has_self,
                params,
                ret,
                generics: [ctx.generics.clone(), generic_params(t, i + 2)].concat(),
                in_fn: ctx.in_fn.clone(),
                name: name.to_string(),
                body: open + 1..end - 1,
            });
            // An item in a body cannot name the outer function's generic parameters.
            let inner = Ctx { module: ctx.module.clone(), owner: None, trait_name: None, method: false, generics: Vec::new(), in_fn: Some(open + 1..end - 1) };
            scan(t, open + 1..end - 1, &inner, file, defs);
            i = end;
            continue;
        }
        if word == Some("impl") && item_position(t, i) {
            let open = (i + 1..range.end).find(|&k| is(t.get(k), '{') || is(t.get(k), ';')).unwrap_or(range.end);
            if is(t.get(open), '{') {
                let (owner, trait_name) = impl_names(&t[i + 1..open]);
                let end = close_of(t, open);
                let inner = Ctx { module: ctx.module.clone(), owner, trait_name, method: true, generics: generic_params(t, i + 1), in_fn: ctx.in_fn.clone() };
                scan(t, open + 1..end - 1, &inner, file, defs);
                i = end;
                continue;
            }
        }
        if word == Some("trait")
            && item_position(t, i)
            && let Some(name) = ident(t.get(i + 1))
        {
            let open = (i + 2..range.end).find(|&k| is(t.get(k), '{') || is(t.get(k), ';')).unwrap_or(range.end);
            if is(t.get(open), '{') {
                let end = close_of(t, open);
                let inner = Ctx { module: ctx.module.clone(), owner: None, trait_name: Some(name.to_string()), method: true, generics: generic_params(t, i + 2), in_fn: ctx.in_fn.clone() };
                scan(t, open + 1..end - 1, &inner, file, defs);
                i = end;
                continue;
            }
        }
        if word == Some("mod")
            && let Some(name) = ident(t.get(i + 1))
            && is(t.get(i + 2), '{')
        {
            let end = close_of(t, i + 2);
            let mut inner = ctx.clone();
            inner.module.push(name.to_string());
            scan(t, i + 3..end - 1, &inner, file, defs);
            i = end;
            continue;
        }
        i += 1;
    }
}

/// One call, or one function named as a value, in a body. `args` is the argument count of a
/// call, None for a function named as a value.
#[derive(Clone, Debug)]
enum Call {
    /// `recv.name(..)`; `on_self` when `recv` is `self`, `typed` when `recv` is a local whose
    /// type `Index::locals` found.
    Method { name: String, on_self: bool, typed: Option<String>, args: usize },
    /// `..::qual::name`, called or named; `root` is the path's first segment.
    Path { name: String, qual: String, root: String, args: Option<usize> },
    /// `name(..)` or `name::<T>(..)`, or `name` or `name::<T>` alone in an argument list, bare or
    /// behind `&`, `&&` or `&mut`.
    Bare { name: String, args: Option<usize> },
}

/// The segment before the `::` at `sep`, and the path's first segment.
fn path_before(t: &[Tok], sep: usize) -> (String, String) {
    let Some(p) = sep.checked_sub(1) else { return (String::new(), String::new()) };
    if is(t.get(p), '>') {
        // `<X as Trait>::name` or `Vec::<u8>::name`: find the `<`.
        let mut depth = 0usize;
        let mut k = p;
        loop {
            match &t[k] {
                Tok::Punct('>') if !(k > 0 && is(t.get(k - 1), '-')) => depth += 1,
                Tok::Punct('<') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            if k == 0 {
                return (String::new(), String::new());
            }
            k -= 1;
        }
        let inner = &t[k + 1..p];
        let q = match inner.iter().position(|x| ident(Some(x)) == Some("as")) {
            Some(a) => last_type_name(&inner[a + 1..]),
            None if k >= 2 && t[k - 1] == Tok::Sep => ident(t.get(k - 2)).map(str::to_string),
            None => last_type_name(inner),
        };
        let q = q.unwrap_or_default();
        return (q.clone(), q);
    }
    let Some(q) = ident(t.get(p)) else { return (String::new(), String::new()) };
    let mut root = p;
    while root >= 2 && t[root - 1] == Tok::Sep && ident(t.get(root - 2)).is_some() {
        root -= 2;
    }
    (q.to_string(), ident(t.get(root)).unwrap_or_default().to_string())
}

fn starts_upper(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_uppercase)
}

/// The type a method call on a value of the type written in `t` looks in: `&`, `mut` and `dyn`
/// dropped, `Arc`, `Box` and `Rc` seen through, and with `unwrap` (a `?` after the call) one
/// `Result` or `Option` too.
fn named_type(t: &[Tok], unwrap: bool) -> Option<String> {
    let mut k = 0;
    while is(t.get(k), '&') || matches!(ident(t.get(k)), Some("mut" | "dyn" | "impl")) {
        k += 1;
    }
    let mut last = ident(t.get(k))?;
    let mut j = k + 1;
    while t.get(j) == Some(&Tok::Sep) {
        let Some(n) = ident(t.get(j + 1)) else { break };
        last = n;
        j += 2;
    }
    let wrapper = matches!(last, "Arc" | "Box" | "Rc") || (unwrap && matches!(last, "Result" | "Option"));
    if wrapper && is(t.get(j), '<') {
        return named_type(&t[j + 1..], false);
    }
    Some(last.to_string())
}

/// A name a body binds, by a `let`, a pattern (`if let`, `while let`, `for`, a match arm) or a
/// closure parameter: in scope from `at` to `end`, with the type the source gives it, if any.
#[derive(Clone, Debug)]
struct Binding {
    at: usize,
    end: usize,
    local: String,
    ty: Option<String>,
}

/// The index of the first bracket after `from` that closes one opened before it.
fn scope_end(t: &[Tok], from: usize) -> usize {
    let mut depth = 0usize;
    for (k, tok) in t.iter().enumerate().skip(from) {
        match tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => {
                if depth == 0 {
                    return k;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    t.len()
}

/// The first token from `from` at bracket depth 0 that `stop` accepts, or the scope's end.
fn find_at_top(t: &[Tok], from: usize, stop: impl Fn(&[Tok], usize) -> bool) -> usize {
    let mut depth = 0usize;
    for k in from..t.len() {
        match &t[k] {
            Tok::Punct('(' | '[' | '{') if depth > 0 || !stop(t, k) => depth += 1,
            Tok::Punct(')' | ']' | '}') if depth == 0 => return k,
            Tok::Punct(')' | ']' | '}') => depth -= 1,
            _ if depth == 0 && stop(t, k) => return k,
            _ => {}
        }
    }
    t.len()
}

/// Whether `t[k]` is the `=` of a `let` or a pattern, not `==`, `=>`, `<=`, `..=` or the like.
fn lone_eq(t: &[Tok], k: usize) -> bool {
    is(t.get(k), '=')
        && !matches!(t.get(k + 1), Some(Tok::Punct('=' | '>')))
        && !matches!(k.checked_sub(1).and_then(|p| t.get(p)), Some(Tok::Punct('=' | '!' | '<' | '>' | '.')))
}

/// The names a pattern in `range` binds: each lower-case name that is not a path, a call or a
/// field after `.`. A struct pattern's field names are counted too, which can only end a type.
fn pattern_names(t: &[Tok], range: Range<usize>) -> Vec<String> {
    range
        .filter(|&k| {
            let next_ok = !matches!(t.get(k + 1), Some(Tok::Sep | Tok::Punct('(' | '{' | '!' | '.')));
            let prev_ok = !matches!(k.checked_sub(1).and_then(|p| t.get(p)), Some(Tok::Sep | Tok::Punct('.')));
            ident(t.get(k)).is_some_and(|s| s != "_" && !starts_upper(s) && !KEYWORDS.contains(&s)) && next_ok && prev_ok
        })
        .filter_map(|k| ident(t.get(k)).map(str::to_string))
        .collect()
}

/// Whether an operand starts at `k`: the token before it cannot end one. A `|` there opens a
/// closure's parameters, not `a | b`, `a || b` or a pattern's `A | B`; a `<` opens a qualified
/// path, not `a < b`.
fn operand_starts(t: &[Tok], k: usize) -> bool {
    match k.checked_sub(1).map(|p| &t[p]) {
        None => true,
        Some(Tok::Ident(s)) => matches!(s.as_str(), "move" | "async" | "return" | "in" | "else" | "break"),
        Some(Tok::Lit | Tok::Sep | Tok::Punct(')' | ']' | '}' | '?' | '|')) => false,
        Some(Tok::Punct(_)) => true,
    }
}

/// Whether the `|` at `k` opens a closure's parameters.
fn opens_closure(t: &[Tok], k: usize) -> bool {
    is(t.get(k), '|') && operand_starts(t, k)
}

/// The names bound in `t` that patterns and closure parameters make, each with no type: `if
/// let` and `while let` to the end of their block, `for` to the end of its loop, a match arm to
/// the end of the arm, a closure parameter to the end of the bracket the closure is in.
fn pattern_bindings(t: &[Tok]) -> Vec<Binding> {
    let mut out = Vec::new();
    let mut bind = |names: Vec<String>, at: usize, end: usize| out.extend(names.into_iter().map(|local| Binding { at, end, local, ty: None }));
    for i in 0..t.len() {
        let prev = i.checked_sub(1).map(|p| &t[p]);
        match ident(t.get(i)) {
            Some("let") if matches!(ident(prev), Some("if" | "while")) || is(prev, '&') => {
                let eq = find_at_top(t, i + 1, lone_eq);
                let open = find_at_top(t, eq, |t, k| is(t.get(k), '{'));
                let end = if open < t.len() && is(t.get(open), '{') { close_of(t, open) } else { scope_end(t, i) };
                bind(pattern_names(t, i + 1..eq), i, end);
            }
            Some("for") => {
                let at_in = find_at_top(t, i + 1, |t, k| matches!(ident(t.get(k)), Some("in")) || matches!(t.get(k), Some(Tok::Punct('{' | ';'))));
                if ident(t.get(at_in)) == Some("in") {
                    let open = find_at_top(t, at_in, |t, k| is(t.get(k), '{'));
                    let end = if is(t.get(open), '{') { close_of(t, open) } else { scope_end(t, i) };
                    bind(pattern_names(t, i + 1..at_in), i, end);
                }
            }
            Some("match") => {
                let open = find_at_top(t, i + 1, |t, k| is(t.get(k), '{'));
                if !is(t.get(open), '{') {
                    continue;
                }
                let shut = close_of(t, open) - 1;
                let mut arm = open + 1;
                while arm < shut {
                    let arrow = find_at_top(t, arm, |t, k| is(t.get(k), '=') && is(t.get(k + 1), '>'));
                    if arrow >= shut {
                        break;
                    }
                    let guard = (arm..arrow).find(|&k| ident(t.get(k)) == Some("if")).unwrap_or(arrow);
                    let body = arrow + 2;
                    let next = if is(t.get(body), '{') {
                        let e = close_of(t, body);
                        if is(t.get(e), ',') { e + 1 } else { e }
                    } else {
                        (find_at_top(t, body, |t, k| is(t.get(k), ',')) + 1).min(shut)
                    };
                    bind(pattern_names(t, arm..guard), arm, next);
                    arm = next;
                }
            }
            _ if opens_closure(t, i) => {
                let shut = (i + 1..t.len()).find(|&k| is(t.get(k), '|')).unwrap_or(t.len());
                bind(pattern_names(t, i + 1..shut), i, scope_end(t, i));
            }
            _ => {}
        }
    }
    out
}

/// The calls in `t`, and the functions it names as values. `locals` holds the names `t` binds,
/// in order of `at`.
fn calls(t: &[Tok], locals: &[Binding]) -> Vec<Call> {
    let mut out = Vec::new();
    for i in 0..t.len() {
        let Tok::Ident(name) = &t[i] else { continue };
        if KEYWORDS.contains(&name.as_str()) || is(t.get(i + 1), '!') {
            continue;
        }
        let mut after = i + 1;
        let turbofish = t.get(after) == Some(&Tok::Sep) && is(t.get(after + 1), '<');
        if turbofish {
            after = angle_end(t, after + 1);
        }
        let called = is(t.get(after), '(');
        let args = called.then(|| arity(t, after, false));
        let prev = i.checked_sub(1).map(|p| &t[p]);
        match prev {
            Some(Tok::Punct('.')) => {
                if let Some(args) = args {
                    let plain = !(i >= 3 && (is(t.get(i - 3), '.') || t[i - 3] == Tok::Sep));
                    let recv = if i >= 2 && plain { ident(t.get(i - 2)) } else { None };
                    let on_self = recv == Some("self");
                    // The newest binding of the name in scope here; one with no type ends the
                    // type an older one gave.
                    let typed = recv.and_then(|r| locals.iter().rev().find(|b| b.at < i && i < b.end && b.local == r)).and_then(|b| b.ty.clone());
                    out.push(Call::Method { name: name.clone(), on_self, typed, args });
                }
            }
            Some(Tok::Sep) => {
                if (t.get(i + 1) == Some(&Tok::Sep) && !turbofish) || (!called && starts_upper(name)) {
                    continue;
                }
                let (qual, root) = path_before(t, i - 1);
                out.push(Call::Path { name: name.clone(), qual, root, args });
            }
            _ => {
                // `name::<T>(..)` is a call and `name::<T>` a value; `name::rest` is a path.
                if (t.get(i + 1) == Some(&Tok::Sep) && !turbofish) || starts_upper(name) || ident(prev) == Some("fn") {
                    continue;
                }
                // A value may be borrowed where it is passed: `f`, `&f`, `&&f` and `&mut f`.
                let mut start = i;
                if start >= 2 && ident(t.get(start - 1)) == Some("mut") && is(t.get(start - 2), '&') {
                    start -= 2;
                }
                while start >= 1 && is(t.get(start - 1), '&') {
                    start -= 1;
                }
                let opens = start.checked_sub(1).map(|p| &t[p]);
                let as_argument = matches!(opens, Some(Tok::Punct('(' | ','))) && (is(t.get(after), ')') || is(t.get(after), ','));
                if called || as_argument {
                    out.push(Call::Bare { name: name.clone(), args });
                }
            }
        }
    }
    out
}

/// The workspace's functions, by name.
struct Index {
    files: Vec<Vec<Tok>>,
    defs: Vec<Def>,
    by_name: BTreeMap<String, Vec<usize>>,
    /// Each workspace crate's workspace dependencies, direct.
    deps: BTreeMap<String, Vec<String>>,
    /// Path roots that name a crate outside the workspace.
    external: BTreeSet<String>,
    /// The names a `use .. as ..` or a `type` alias gives anywhere in the workspace, each to every
    /// name it leads to through any number of renames.
    aliases: BTreeMap<String, BTreeSet<String>>,
}

/// Each name `t` gives another, as (alias, the name it renames): `use .. as alias`, and `type
/// Alias = ..;` with an impl's associated type, which renames the last name at the top of each
/// `+` term of its right side (`Analyzer` in `crate::analysis::Analyzer`, `Arc` in
/// `Arc<Mutex<Hold>>`). `as _`, `self as` and a function pointer type are left out.
fn aliases_in(t: &[Tok]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for u in (0..t.len()).filter(|&u| item_position(t, u)) {
        let stop = (u..t.len()).find(|&k| is(t.get(k), ';')).unwrap_or(t.len());
        match ident(t.get(u)) {
            Some("use") => {
                for k in u + 1..stop {
                    if let (Some(real), Some("as"), Some(alias)) = (ident(t.get(k)), ident(t.get(k + 1)), ident(t.get(k + 2)))
                        && !matches!(real, "self" | "crate" | "super")
                        && alias != "_"
                    {
                        out.push((alias.to_string(), real.to_string()));
                    }
                }
            }
            Some("type") => {
                let Some(alias) = ident(t.get(u + 1)) else { continue };
                let eq = if is(t.get(u + 2), '<') { angle_end(t, u + 2) } else { u + 2 };
                if !lone_eq(t, eq) || ident(t.get(eq + 1)) == Some("fn") {
                    continue;
                }
                let rhs = &t[(eq + 1).min(stop)..stop];
                let (mut depth, mut from) = (0i32, 0);
                for k in 0..=rhs.len() {
                    if k == rhs.len() || (depth == 0 && is(rhs.get(k), '+')) {
                        out.extend(last_type_name(&rhs[from..k]).filter(|real| real != alias).map(|real| (alias.to_string(), real)));
                        from = k + 1;
                        continue;
                    }
                    match &rhs[k] {
                        Tok::Punct('<' | '(' | '[') => depth += 1,
                        Tok::Punct(')' | ']') => depth -= 1,
                        _ if closes_angle(rhs, k) => depth -= 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The crate a workspace-relative path is in: `ps3300-audio` for `crates/ps3300-audio/src/..`.
fn crate_of(path: &str) -> &str {
    path.split('/').nth(1).unwrap_or_default()
}

/// The module path of a file under its crate's `src`.
fn module_of(path: &str) -> Vec<String> {
    let under: Vec<&str> = path.split('/').skip(3).collect();
    let mut m: Vec<String> = under.iter().map(|s| s.trim_end_matches(".rs").to_string()).collect();
    if matches!(m.last().map(String::as_str), Some("lib" | "main" | "mod")) {
        m.pop();
    }
    m
}

impl Index {
    /// `sources` as (workspace-relative path, text); `manifests` as (crate, Cargo.toml text).
    fn build(sources: &[(String, String)], manifests: &[(String, String)]) -> Index {
        let mut deps = BTreeMap::new();
        let roots = ["std", "core", "alloc", "f32", "f64", "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize", "char", "str"];
        let mut external: BTreeSet<String> = roots.iter().map(|s| s.to_string()).collect();
        for (krate, toml) in manifests {
            let mut own = Vec::new();
            let (mut in_deps, mut dev) = (false, false);
            for line in toml.lines().map(str::trim) {
                if line.starts_with('[') {
                    in_deps = line.ends_with("dependencies]");
                    dev = line.contains("dev-dependencies");
                    continue;
                }
                let Some(key) = line.split(['=', '.', ' ']).next().filter(|n| in_deps && !n.is_empty()) else { continue };
                // `audio = { package = "ps3300-audio", .. }` is ps3300-audio, named `audio` in paths.
                let package = line.split_once("package").filter(|(_, rest)| rest.trim_start().starts_with('='));
                let name = package.and_then(|(_, rest)| rest.split('"').nth(1)).unwrap_or(key);
                if !name.starts_with("ps3300-") {
                    external.insert(key.replace('-', "_"));
                } else if !dev {
                    own.push(name.to_string());
                }
            }
            deps.insert(krate.clone(), own);
        }
        let mut lexed: Vec<(String, Vec<Tok>, Vec<String>)> = sources
            .iter()
            .map(|(path, text)| {
                let (toks, test_mods) = drop_test_items(&lex(text));
                (path.clone(), toks, test_mods)
            })
            .collect();
        // A `#[cfg(test)] mod name;` makes `name.rs` and everything under `name/` test code.
        let test_modules: Vec<String> = lexed
            .iter()
            .flat_map(|(path, _, mods)| {
                let dir = match path.rsplit_once('/') {
                    Some((d, "lib.rs" | "main.rs" | "mod.rs")) => d.to_string(),
                    _ => path.trim_end_matches(".rs").to_string(),
                };
                mods.iter().map(move |m| format!("{dir}/{m}"))
            })
            .collect();
        lexed.retain(|(path, _, _)| !test_modules.iter().any(|m| *path == format!("{m}.rs") || path.starts_with(&format!("{m}/"))));
        let mut files = Vec::new();
        let mut defs = Vec::new();
        let mut renames: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, toks, _) in lexed {
            let ctx = Ctx { module: module_of(&path), owner: None, trait_name: None, method: false, generics: Vec::new(), in_fn: None };
            let file_ix = files.len();
            scan(&toks, 0..toks.len(), &ctx, (crate_of(&path), &path, file_ix), &mut defs);
            for (alias, real) in aliases_in(&toks) {
                renames.entry(alias).or_default().insert(real);
            }
            files.push(toks);
        }
        // A rename of a rename (`use a::f as g; use self::g as h;`) leads on to `f`.
        let aliases = renames
            .keys()
            .map(|alias| {
                let (mut seen, mut todo) = (BTreeSet::new(), vec![alias]);
                while let Some(n) = todo.pop() {
                    for real in renames.get(n).into_iter().flatten() {
                        if real != alias && seen.insert(real.clone()) {
                            todo.push(real);
                        }
                    }
                }
                (alias.clone(), seen)
            })
            .collect();
        let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (k, d) in defs.iter().enumerate() {
            by_name.entry(d.name.clone()).or_default().push(k);
        }
        Index { files, defs, by_name, deps, external, aliases }
    }

    /// `call` once for each name a rename (`use .. as ..`, `type`) leads to from a name in it, in
    /// that name's place: a function's name, or the type or module a path goes through. Empty
    /// when it names no alias. A `pub use a::f as g` is seen from every file, as a call can name
    /// `g` through the module that re-exports it.
    fn unaliased(&self, call: &Call) -> Vec<Call> {
        let with_real = |s: &String| -> Vec<String> { std::iter::once(s.clone()).chain(self.aliases.get(s).into_iter().flatten().cloned()).collect() };
        match call {
            Call::Bare { name, args } => with_real(name).into_iter().skip(1).map(|name| Call::Bare { name, args: *args }).collect(),
            Call::Path { name, qual, root, args } => {
                let mut out = Vec::new();
                for n in with_real(name) {
                    for q in with_real(qual) {
                        if (&n, &q) != (name, qual) {
                            out.push(Call::Path { name: n.clone(), qual: q, root: root.clone(), args: *args });
                        }
                    }
                }
                out
            }
            Call::Method { .. } => Vec::new(),
        }
    }

    /// Whether type names `a` and `b` can name one type: they are equal, or renames lead from one
    /// to the other or from both to one name. `type Frames = Analyzer` makes an `impl Frames`
    /// method one of `Analyzer`'s.
    fn same_type(&self, a: &str, b: &str) -> bool {
        let (to_a, to_b) = (self.aliases.get(a), self.aliases.get(b));
        a == b || to_a.is_some_and(|r| r.contains(b)) || to_b.is_some_and(|r| r.contains(a)) || to_a.zip(to_b).is_some_and(|(x, y)| !x.is_disjoint(y))
    }

    /// The one definition at (file, impl type, name); panics when there is none or more than one.
    fn find(&self, (file, owner, name): At) -> usize {
        let hits: Vec<usize> = self.by_name.get(name).into_iter().flatten().copied().filter(|&k| self.defs[k].file == file && self.defs[k].owner.as_deref() == owner).collect();
        assert_eq!(hits.len(), 1, "{file} {owner:?}::{name}: found {} definitions; the walk names its ends by these and must be updated", hits.len());
        hits[0]
    }

    /// The crate and every workspace crate it depends on, transitively.
    fn reach(&self, krate: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![krate.to_string()];
        while let Some(k) = todo.pop() {
            if seen.insert(k.clone()) {
                todo.extend(self.deps.get(&k).into_iter().flatten().cloned());
            }
        }
        seen
    }

    fn body(&self, d: usize) -> &[Tok] {
        &self.files[self.defs[d].file_ix][self.defs[d].body.clone()]
    }

    /// The names `d`'s body binds, in order of `at`. A `let x` statement gives `x` the type the
    /// source writes: `let x: T`, `let x = T { .. }`, and `let x = T::f(..);` or `..)?;` where a
    /// `T::f` returns `Self` or `T`, from the end of the statement to the end of its block. Every
    /// other binding of a name (an untyped `let`, a pattern, a closure parameter) has no type, so
    /// it ends the type an older binding gave until it goes out of scope.
    fn locals(&self, d: usize) -> Vec<Binding> {
        let (t, from) = (self.body(d), &self.defs[d]);
        let mut out = pattern_bindings(t);
        for i in 0..t.len() {
            let prev = i.checked_sub(1).map(|p| &t[p]);
            if ident(t.get(i)) != Some("let") || matches!(ident(prev), Some("if" | "while")) || is(prev, '&') {
                continue;
            }
            let eq = find_at_top(t, i + 1, |t, k| lone_eq(t, k) || matches!(t.get(k), Some(Tok::Punct(':' | ';'))));
            let end = scope_end(t, i);
            let k = if ident(t.get(i + 1)) == Some("mut") { i + 2 } else { i + 1 };
            let simple = ident(t.get(k)).filter(|l| k + 1 == eq && !starts_upper(l) && !KEYWORDS.contains(l));
            let Some(local) = simple else {
                out.extend(pattern_names(t, i + 1..eq).into_iter().map(|local| Binding { at: i, end, local, ty: None }));
                continue;
            };
            let ty = if is(t.get(eq), ':') {
                named_type(&t[eq + 1..], false)
            } else if is(t.get(eq), '=') {
                self.constructed(t, eq + 1, from)
            } else {
                None
            };
            let ty = ty.and_then(|ty| if ty == "Self" { from.owner.clone() } else { Some(ty) }).filter(|ty| starts_upper(ty));
            // A typed name is bound once its statement ends: `let x: T = x.f();` calls the old `x`.
            let at = if ty.is_some() { find_at_top(t, i + 1, |t, k| is(t.get(k), ';')) } else { i };
            out.push(Binding { at, end, local: local.to_string(), ty });
        }
        out.sort_by_key(|b| b.at);
        out
    }

    /// The type of the value the expression at `k` of `t` makes, when it is `T { .. }`, `T(..)`,
    /// or `T::f(..)` followed by `;` or `?;` with a `T::f` that returns `Self` or `T`.
    fn constructed(&self, t: &[Tok], k: usize, from: &Def) -> Option<String> {
        let mut segs = vec![ident(t.get(k))?];
        let mut j = k + 1;
        while t.get(j) == Some(&Tok::Sep) {
            if is(t.get(j + 1), '<') {
                j = angle_end(t, j + 1);
                continue;
            }
            segs.push(ident(t.get(j + 1))?);
            j += 2;
        }
        let ty = segs.iter().copied().find(|s| starts_upper(s))?;
        let ty = if ty == "Self" { from.owner.clone()? } else { ty.to_string() };
        let last = segs.last()?;
        if is(t.get(j), '{') || (is(t.get(j), '(') && starts_upper(last)) {
            return Some(ty);
        }
        if !is(t.get(j), '(') {
            return None;
        }
        let shut = close_of(t, j);
        let unwrap = is(t.get(shut), '?');
        if !is(t.get(shut + usize::from(unwrap)), ';') {
            return None;
        }
        let made_here = |x: &Def| x.owner.as_deref() == Some(ty.as_str()) && named_type(&x.ret, unwrap).is_some_and(|r| r == "Self" || r == ty);
        self.by_name.get(*last)?.iter().any(|&x| made_here(&self.defs[x])).then_some(ty)
    }

    /// The definitions `call`, made in `from`, can name, as written and with each `use .. as ..`
    /// alias in it read as the name it renames.
    fn resolve(&self, call: &Call, from: &Def, scope: &BTreeSet<String>) -> Vec<usize> {
        let mut out = self.resolve_as_written(call, from, scope);
        out.extend(self.unaliased(call).iter().flat_map(|real| self.resolve_as_written(real, from, scope)));
        out
    }

    /// The definitions `call`, made in `from`, can name: in `from`'s crate or a crate it depends
    /// on, or, for a method of a trait impl, in any crate of the entry's `scope` (generic code
    /// can call an impl in a crate it does not depend on; it cannot call an inherent method or a
    /// free function there).
    fn resolve_as_written(&self, call: &Call, from: &Def, scope: &BTreeSet<String>) -> Vec<usize> {
        let (name, args, dot) = match call {
            Call::Method { name, args, .. } => (name, Some(*args), true),
            Call::Path { name, args, .. } | Call::Bare { name, args } => (name, *args, false),
        };
        let visible = self.reach(&from.krate);
        let pick = |keep: &dyn Fn(&Def) -> bool| -> Vec<usize> {
            let seen = |d: &Def| visible.contains(&d.krate) || (scope.contains(&d.krate) && d.owner.is_some() && d.trait_name.is_some());
            let fits = |d: &Def| seen(d) && d.takes(args, dot) && keep(d);
            self.by_name.get(name).into_iter().flatten().copied().filter(|&k| fits(&self.defs[k])).collect()
        };
        match call {
            Call::Method { on_self, typed, .. } => {
                // The receiver's own type first: `self` in a method, or a local `locals` typed.
                // A type with no such method (a deref, a wrapper the constructor added) falls
                // back to every method of the name.
                let recv = if *on_self { from.owner.as_ref() } else { typed.as_ref() };
                if let Some(ty) = recv {
                    let own = pick(&|d| d.method && d.owner.as_ref() == Some(ty));
                    if !own.is_empty() {
                        return own;
                    }
                }
                pick(&|d| d.method)
            }
            Call::Path { qual, root, .. } => {
                if starts_upper(qual) {
                    // `Self` is the impl's type, or in a trait's default method the trait.
                    let ty = if qual == "Self" { from.owner.as_ref().or(from.trait_name.as_ref()) } else { Some(qual) };
                    let named = |d: &Def| ty.is_some_and(|ty| [&d.owner, &d.trait_name].into_iter().flatten().any(|n| self.same_type(n, ty)));
                    let own = pick(&|d| d.method && named(d));
                    if !own.is_empty() {
                        return own;
                    }
                    // A generic parameter (`T::new`, or `Frames::new` in `fn f<Frames: X>`) can
                    // be any type. A name of one or two letters is taken for one too.
                    if qual.len() <= 2 || from.generics.contains(qual) {
                        return pick(&|d| d.method);
                    }
                    // A type with no `name` of its own can have one no impl names it in: a
                    // trait's default method, or a method of an impl on the impl's own generic
                    // parameter (`impl<T: X> Y for T`). A type outside the workspace
                    // (`Arc::new`) reaches only those.
                    return pick(&|d| d.method && d.owner.as_ref().is_none_or(|o| d.generics.contains(o)));
                }
                if self.external.contains(root) || qual.is_empty() {
                    return Vec::new();
                }
                if !matches!(qual.as_str(), "crate" | "self" | "super") && !qual.starts_with("ps3300_") {
                    let in_module = pick(&|d| !d.method && d.module.last() == Some(qual));
                    if !in_module.is_empty() {
                        return in_module;
                    }
                }
                pick(&|d| !d.method)
            }
            Call::Bare { .. } => {
                // A free function of the calling module is the one called: it shadows a glob
                // import, and an explicit import of the same name does not compile. One nested in
                // a function body is seen only inside that body.
                let module_level = pick(&|d| !d.method && d.in_fn.is_none() && d.file == from.file && d.module == from.module);
                let nested = pick(&|d| !d.method && d.file == from.file && d.in_fn.as_ref().is_some_and(|r| r.contains(&from.body.start)));
                let mut out = if module_level.is_empty() { pick(&|d| !d.method) } else { module_level };
                out.extend(nested);
                out
            }
        }
    }

    /// Every definition within `depth` calls of `entry`: definition -> (calls from the entry, caller).
    fn walk(&self, entry: usize, depth: usize) -> BTreeMap<usize, (usize, Option<usize>)> {
        let scope = self.reach(&self.defs[entry].krate);
        let mut seen = BTreeMap::from([(entry, (0, None))]);
        let mut todo = VecDeque::from([(entry, 0)]);
        while let Some((d, level)) = todo.pop_front() {
            if level >= depth {
                continue;
            }
            for call in calls(self.body(d), &self.locals(d)) {
                for target in self.resolve(&call, &self.defs[d], &scope) {
                    if let std::collections::btree_map::Entry::Vacant(v) = seen.entry(target) {
                        v.insert((level + 1, Some(d)));
                        todo.push_back((target, level + 1));
                    }
                }
            }
        }
        seen
    }

    /// The calls from the entry to `d`, as labels.
    fn chain(&self, walked: &BTreeMap<usize, (usize, Option<usize>)>, d: usize) -> Vec<String> {
        let mut out = vec![self.defs[d].label()];
        let mut at = d;
        while let Some(&(_, Some(caller))) = walked.get(&at) {
            out.push(self.defs[caller].label());
            at = caller;
        }
        out.reverse();
        out
    }

    /// Each loop in `loops` the walk from `entry` reaches, with its chain of calls.
    fn reached_loops(&self, entry: usize, loops: &[usize], depth: usize) -> Vec<Vec<String>> {
        let walked = self.walk(entry, depth);
        loops.iter().filter(|l| walked.contains_key(l)).map(|&l| self.chain(&walked, l)).collect()
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())).filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Every `crates/*/src/**/*.rs` file as (workspace-relative path, text), and every crate's
/// Cargo.toml as (crate, text).
fn workspace_sources() -> (Texts, Texts) {
    let root = workspace_root();
    let mut crates: Vec<PathBuf> = std::fs::read_dir(root.join("crates")).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join("Cargo.toml").exists()).collect();
    crates.sort();
    let (mut sources, mut manifests) = (Vec::new(), Vec::new());
    for c in crates {
        let name = c.file_name().unwrap().to_string_lossy().into_owned();
        manifests.push((name.clone(), std::fs::read_to_string(c.join("Cargo.toml")).unwrap()));
        let mut files = Vec::new();
        rust_files(&c.join("src"), &mut files);
        for f in files {
            let rel = format!("crates/{name}/{}", f.strip_prefix(&c).unwrap().to_string_lossy().replace('\\', "/"));
            sources.push((rel, std::fs::read_to_string(&f).unwrap()));
        }
    }
    (sources, manifests)
}

/// Every entry's walk to `DEPTH`, and the loops it reached, as chains of calls.
fn live_paths_into_loops(ix: &Index) -> Vec<Vec<String>> {
    let loops: Vec<usize> = LOOPS.iter().map(|&l| ix.find(l)).collect();
    ENTRIES.iter().flat_map(|&e| ix.reached_loops(ix.find(e), &loops, DEPTH)).collect()
}

/// Traits whose methods run where no call to them is written: drop glue at the end of a scope,
/// `Deref` and `Index` on `*x`, `x.f` and `x[i]`, the operators, a `for` loop and the iterator
/// adaptors of std, `?` through `From`, the format macros, comparisons and hashing inside sorts
/// and maps, and std helpers such as `collect`, `parse`, `sum`, `unwrap_or_default` and `clone`
/// inside a derive.
const IMPLICIT: [&str; 50] = [
    "Drop", "Deref", "DerefMut", "Index", "IndexMut", "Add", "Sub", "Mul", "Div", "Rem", "Neg", "Not", "BitAnd", "BitOr",
    "BitXor", "Shl", "Shr", "AddAssign", "SubAssign", "MulAssign", "DivAssign", "RemAssign", "BitAndAssign", "BitOrAssign",
    "BitXorAssign", "ShlAssign", "ShrAssign", "PartialEq", "PartialOrd", "Ord", "Hash", "Iterator", "IntoIterator",
    "DoubleEndedIterator", "From", "TryFrom", "FromStr", "FromIterator", "Extend", "Sum", "Product", "Display", "Debug",
    "Write", "Default", "Clone", "Future", "AsRef", "Borrow", "Error",
];

/// The methods of every impl of an `IMPLICIT` trait in a crate an entry's walk can reach, as
/// roots of walks of their own: wherever such a method runs on a live path, what it reaches is
/// what its own walk reaches.
fn implicit_roots(ix: &Index) -> Vec<usize> {
    let scope: BTreeSet<String> = ENTRIES.iter().flat_map(|&e| ix.reach(&ix.defs[ix.find(e)].krate)).collect();
    (0..ix.defs.len())
        .filter(|&k| {
            let d = &ix.defs[k];
            scope.contains(&d.krate) && d.owner.is_some() && d.trait_name.as_deref().is_some_and(|t| IMPLICIT.contains(&t))
        })
        .collect()
}

/// Every implicitly called method's walk to `DEPTH`, and the loops it reached, as chains of calls.
fn implicit_paths_into_loops(ix: &Index) -> Vec<Vec<String>> {
    let loops: Vec<usize> = LOOPS.iter().map(|&l| ix.find(l)).collect();
    implicit_roots(ix).into_iter().flat_map(|r| ix.reached_loops(r, &loops, DEPTH)).collect()
}

/// How many functions the walk from `root` reached, and the most calls it took to reach one.
fn walk_size(ix: &Index, root: usize) -> (usize, usize) {
    let walked = ix.walk(root, DEPTH);
    (walked.len(), walked.values().map(|&(level, _)| level).max().unwrap_or(0))
}

fn report(ix: &Index) -> String {
    let mut out = String::new();
    for &e in &ENTRIES {
        let entry = ix.find(e);
        let walked = ix.walk(entry, DEPTH);
        let deepest = walked.values().map(|&(level, _)| level).max().unwrap_or(0);
        out += &format!("{} walked {} functions, the last at depth {deepest} of {DEPTH}:\n", ix.defs[entry].label(), walked.len());
        let mut rows: Vec<(usize, String)> = walked.iter().map(|(&d, &(level, _))| (level, ix.defs[d].label())).collect();
        rows.sort();
        for (level, label) in rows {
            out += &format!("  {level} {label}\n");
        }
    }
    out
}

#[test]
fn no_live_entry_reaches_a_threaded_frame_loop() {
    let (sources, manifests) = workspace_sources();
    let ix = Index::build(&sources, &manifests);
    let hits = live_paths_into_loops(&ix);
    eprintln!("{}", report(&ix));
    assert!(hits.is_empty(), "a live path reaches a threaded frame loop within {DEPTH} calls:\n{}", hits.iter().map(|c| c.join("\n  -> ")).collect::<Vec<_>>().join("\n\n"));
}

/// A method the language or std calls where no call is written (a `Drop`, an operator, a
/// `Display`) reaches no loop, so none can run one on a live path, wherever it is dropped,
/// formatted or compared.
#[test]
fn no_implicitly_called_impl_reaches_a_threaded_frame_loop() {
    let (sources, manifests) = workspace_sources();
    let ix = Index::build(&sources, &manifests);
    let roots: Vec<String> = implicit_roots(&ix)
        .into_iter()
        .map(|r| {
            let (size, deepest) = walk_size(&ix, r);
            format!("{} walked {size} functions, the last at depth {deepest}", ix.defs[r].label())
        })
        .collect();
    eprintln!("{} implicitly called methods walked:\n  {}", roots.len(), roots.join("\n  "));
    let hits = implicit_paths_into_loops(&ix);
    assert!(hits.is_empty(), "an implicitly called method reaches a threaded frame loop within {DEPTH} calls:\n{}", hits.iter().map(|c| c.join("\n  -> ")).collect::<Vec<_>>().join("\n\n"));
}

/// The walk is not empty: each entry reaches functions known to be on its path, across a crate
/// boundary for the policy run.
#[test]
fn the_walk_crosses_into_the_readers_and_the_core_runner() {
    let (sources, manifests) = workspace_sources();
    let ix = Index::build(&sources, &manifests);
    let expect: [(At, At); 5] = [
        (ENTRIES[0], ("crates/ps3300-audio/src/gesture.rs", Some("PitchTracker"), "track")),
        (ENTRIES[1], ("crates/ps3300-audio/src/voice.rs", None, "formants_of")),
        (ENTRIES[2], ("crates/ps3300-audio/src/guard.rs", Some("LevelGuard"), "observe")),
        (ENTRIES[3], ("crates/ps3300-audio/src/voice.rs", Some("LiveVoice"), "read_with_bands")),
        (ENTRIES[4], ("crates/ps3300-audio/src/guard.rs", Some("GuardWatch"), "arm")),
    ];
    for (entry, on_path) in expect {
        let walked = ix.walk(ix.find(entry), DEPTH);
        let target = ix.find(on_path);
        assert!(walked.contains_key(&target), "{} does not reach {}; the walk is blind. It walked {} functions", ix.defs[ix.find(entry)].label(), ix.defs[target].label(), walked.len());
    }
    let run = ix.walk(ix.find(ENTRIES[3]), DEPTH);
    for at in [
        ("crates/ps3300-core/src/policy.rs", Some("Runner"), "tick"),
        ("crates/ps3300-core/src/policy.rs", Some("SungState"), "pitch_batch"),
        ("crates/ps3300-audio/src/voice.rs", Some("LiveVoice"), "read_pitch"),
    ] {
        assert!(run.contains_key(&ix.find(at)), "run_blocking does not reach {at:?}");
    }
}

/// A fixture workspace: a live entry calls a helper that calls `analyze_note`, which runs its
/// frames through `map_in_order`. Another reaches a loop only from a `#[cfg(test)]` line and
/// through a file only a `#[cfg(test)] mod` declares.
fn fixture() -> Index {
    let (sources, manifests) = fixture_texts();
    Index::build(&sources, &manifests)
}

/// `fixture`'s sources and manifests.
fn fixture_texts() -> (Texts, Texts) {
    let voice = r#"
        pub struct LiveVoice { a: Analyzer }
        impl LiveVoice {
            pub fn read(&self, x: &[f32]) -> f32 { self.smooth(x) }
            pub fn read_with_bands(&self, x: &[f32]) -> f32 {
                #[cfg(test)]
                self.a.centroid_track(x);
                test_helper(x);
                0.0
            }
            fn smooth(&self, x: &[f32]) -> f32 { self.a.analyze_note(x, "a { brace in a string").level }
        }
        /// fn analyze_note(x) in a doc comment is not a definition
        pub fn analyze(x: &[f32]) -> u32 { 0 }
    "#;
    let analysis = r#"
        pub(crate) fn map_in_order<T>(items: &[T]) -> Vec<T> { std::thread::scope(|s| Vec::new()) }
        pub struct Analyzer;
        impl Analyzer {
            pub fn analyze_note(&self, x: &[f32], w: &str) -> Note { let '{' = 'x'; map_in_order(x) }
            pub fn centroid_track(&self, x: &[f32]) -> Vec<f32> { map_in_order(x) }
        }
    "#;
    let guard = "pub struct GuardWatch; impl GuardWatch { pub fn arm() {} }";
    let policy = "fn run_blocking() { let v = LiveVoice::new(); }";
    let server = "pub struct Ps3300McpServer; impl Ps3300McpServer { pub(crate) fn guard_sound_on(&self) { GuardWatch::arm(); } }";
    let sources = [
        ("crates/ps3300-mcp/src/server.rs", server),
        ("crates/ps3300-audio/src/lib.rs", "pub mod voice;\n#[cfg(test)]\nmod test_only;\n"),
        ("crates/ps3300-audio/src/test_only.rs", "pub fn test_helper(x: &[f32]) { Analyzer::new().centroid_track(x); }"),
        ("crates/ps3300-audio/src/voice.rs", voice),
        ("crates/ps3300-audio/src/analysis.rs", analysis),
        ("crates/ps3300-audio/src/guard.rs", guard),
        ("crates/ps3300-mcp/src/policy_tools.rs", policy),
    ];
    let manifests = [("ps3300-audio", "[dependencies]\nrustfft = \"6\"\n"), ("ps3300-mcp", "[dependencies]\nps3300-audio.workspace = true\n")];
    (sources.map(|(p, s)| (p.to_string(), s.to_string())).to_vec(), manifests.map(|(c, s)| (c.to_string(), s.to_string())).to_vec())
}

/// For each of `plants` as (what it shows, code put first in the fixture's
/// `LiveVoice::read_with_bands`, items added to its `voice.rs`, the chain of calls it must make
/// or None for one that must reach no loop), the ones the walk gets wrong.
fn fixture_misses(plants: &[(&str, &str, &str, Option<&[&str]>)]) -> Vec<String> {
    let (sources, manifests) = fixture_texts();
    let mut missed = Vec::new();
    for &(what, code, items, want) in plants {
        let ix = Index::build(&planted(&sources, "crates/ps3300-audio/src/voice.rs", "pub fn read_with_bands(&self", code, items), &manifests);
        let hits = live_paths_into_loops(&ix);
        let from_read_with_bands: Vec<&Vec<String>> = hits.iter().filter(|c| c[0].ends_with("LiveVoice::read_with_bands")).collect();
        let right = match want {
            Some(want) => from_read_with_bands.iter().any(|c| c.iter().map(String::as_str).eq(want.iter().copied())),
            None => from_read_with_bands.is_empty(),
        };
        if !right {
            missed.push(format!("{what}: want {want:?}, found {from_read_with_bands:?}"));
        }
    }
    missed
}

const READ_WITH_BANDS: &str = "ps3300-audio/src/voice.rs LiveVoice::read_with_bands";
const MAP_IN_ORDER: &str = "ps3300-audio/src/analysis.rs map_in_order";

/// A generic function called or named with a turbofish is followed. Seen failing with
/// the `&& !turbofish` in `calls`' last branch taken out (both plants missed), and with that
/// branch's `as_argument` reading `t.get(i + 1)` in place of `t.get(after)` (the value missed).
#[test]
fn a_turbofish_call_and_a_turbofish_value_are_followed() {
    let missed = fixture_misses(&[
        (
            "a call with a turbofish",
            "frames_of::<f32>(x);",
            "\nfn frames_of<T>(x: &[T]) -> usize { map_in_order::<T>(x).len() }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs frames_of", MAP_IN_ORDER]),
        ),
        (
            "a function named as a value with a turbofish",
            "let _ = x.iter().map(level_of::<f32>);",
            "\nfn level_of<T>(x: T) -> Vec<T> { map_in_order(&[x]) }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs level_of", MAP_IN_ORDER]),
        ),
    ]);
    assert!(missed.is_empty(), "turbofish plants missed:\n{}", missed.join("\n"));
}

/// A function passed as a value behind a reference is followed. Seen failing with the
/// `&` and `&mut` skips in `calls`' last branch taken out (all three plants missed).
#[test]
fn a_function_passed_behind_a_reference_is_followed() {
    let missed = fixture_misses(&[
        (
            "a function behind &, with a turbofish",
            "let _ = take_fn(&level_of::<f32>);",
            "\nfn take_fn<F>(f: &F) -> usize { 0 }\nfn level_of<T>(x: T) -> Vec<T> { map_in_order(&[x]) }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs level_of", MAP_IN_ORDER]),
        ),
        (
            "a function behind &",
            "let _ = take_fn(1, &level_of);",
            "\nfn take_fn<F>(n: usize, f: &F) -> usize { n }\nfn level_of(x: f32) -> Vec<f32> { map_in_order(&[x]) }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs level_of", MAP_IN_ORDER]),
        ),
        (
            "a function behind &mut",
            "let _ = take_fn(&mut level_of, 1);",
            "\nfn take_fn<F>(f: &mut F, n: usize) -> usize { n }\nfn level_of(x: f32) -> Vec<f32> { map_in_order(&[x]) }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs level_of", MAP_IN_ORDER]),
        ),
    ]);
    assert!(missed.is_empty(), "plants behind a reference missed:\n{}", missed.join("\n"));
}

/// `Quiet::go` reaches no loop and `Loud::go` does: a call `v.go(x)` that the walk wrongly
/// sends to `Quiet` alone misses the loop.
const QUIET_AND_LOUD: &str = "
pub struct Quiet;
impl Quiet { pub fn go(&self, x: &[f32]) -> usize { 0 } }
pub struct Loud;
impl Loud { pub fn go(&self, x: &[f32]) -> usize { map_in_order(x).len() } }
fn make_loud() -> Loud { Loud }
fn maybe_loud() -> Option<Loud> { None }
";

/// A local's type holds only while no later binding of its name is in scope. Seen
/// failing with `calls`' receiver lookup reading only typed bindings (`locals.iter().rev()
/// .filter(|b| b.ty.is_some())`): the first five plants missed. Seen failing with `i < b.end &&`
/// taken out of that lookup: the block plant missed. Seen failing with `locals` binding a typed
/// name at its `let` (`let at = i;`): the initializer plant missed. The last plant holds a typed
/// local to its own method, so a walk that dropped every type would fail it.
#[test]
fn a_later_binding_of_a_name_ends_the_type_an_earlier_one_gave() {
    let loud: &[&str] = &[READ_WITH_BANDS, "ps3300-audio/src/voice.rs Loud::go", MAP_IN_ORDER];
    let missed = fixture_misses(&[
        ("an untyped let", "let v: Quiet = Quiet; let v = make_loud(); v.go(x);", QUIET_AND_LOUD, Some(loud)),
        ("if let", "let v: Quiet = Quiet; if let Some(v) = maybe_loud() { v.go(x); }", QUIET_AND_LOUD, Some(loud)),
        ("a match arm", "let v: Quiet = Quiet; match maybe_loud() { Some(v) => { v.go(x); } None => {} }", QUIET_AND_LOUD, Some(loud)),
        ("a for loop", "let v: Quiet = Quiet; for v in maybe_loud() { v.go(x); }", QUIET_AND_LOUD, Some(loud)),
        ("a closure parameter", "let v: Quiet = Quiet; let _ = maybe_loud().map(|v| v.go(x));", QUIET_AND_LOUD, Some(loud)),
        ("a typed let in a block that has ended", "let v = make_loud(); { let v: Quiet = Quiet; } v.go(x);", QUIET_AND_LOUD, Some(loud)),
        ("a typed let's own initializer", "let v = make_loud(); let v: Quiet = { v.go(x); Quiet };", QUIET_AND_LOUD, Some(loud)),
        ("a typed local in scope", "let v: Quiet = Quiet; v.go(x);", QUIET_AND_LOUD, None),
    ]);
    assert!(missed.is_empty(), "shadowing plants the walk got wrong:\n{}", missed.join("\n"));
}

/// A name `use .. as ..` gives reaches what it renames, in the file that renames it and
/// through a module that re-exports it (`pub use ps3300_core::codec::cc_to_ten_bit as
/// cc_to_10bit` in ps3300-midi's `sysex.rs`). Seen failing with the `out.extend(self.unaliased
/// (..))` line taken out of `Index::resolve`: the first and third plants missed, and the second,
/// a type, is still found through `same_type`. With `same_type(n, ty)` also replaced by `n ==
/// ty`, all three missed.
#[test]
fn a_name_use_as_gives_reaches_what_it_renames() {
    let missed = fixture_misses(&[
        (
            "a function renamed in the calling file",
            "frames_in_order(x);",
            "\nuse crate::analysis::map_in_order as frames_in_order;\n",
            Some(&[READ_WITH_BANDS, MAP_IN_ORDER]),
        ),
        (
            "a type renamed in the calling file",
            "Frames::centroid_track(&self.a, x);",
            "\nuse crate::analysis::Analyzer as Frames;\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/analysis.rs Analyzer::centroid_track"]),
        ),
        (
            "a function re-exported under a new name",
            "crate::voice::frames_api::frames(x);",
            "\npub mod frames_api { pub use crate::analysis::map_in_order as frames; }\n",
            Some(&[READ_WITH_BANDS, MAP_IN_ORDER]),
        ),
    ]);
    assert!(missed.is_empty(), "renamed plants missed:\n{}", missed.join("\n"));
}

const TRACK: &[&str] = &[READ_WITH_BANDS, "ps3300-audio/src/analysis.rs Analyzer::centroid_track"];

/// A name a `type` alias gives, an impl's associated type included, reaches the type it
/// renames, and a rename of a rename reaches the first name. Seen failing with the
/// `Some("type")` arm of `aliases_in` taken out: the first three plants and the last missed.
/// Seen failing with `Index::build` following renames one step only (its `todo.push(real)` taken
/// out): the last two missed.
#[test]
fn a_type_alias_and_a_rename_of_a_rename_reach_what_they_rename() {
    let missed = fixture_misses(&[
        ("a type alias in the calling file", "Frames::centroid_track(&self.a, x);", "\ntype Frames = crate::analysis::Analyzer;\n", Some(TRACK)),
        ("a type alias in the calling body", "type Frames = crate::analysis::Analyzer; Frames::centroid_track(&self.a, x);", "", Some(TRACK)),
        (
            "an impl's associated type",
            "<Mic as Source>::Frames::centroid_track(&self.a, x);",
            "\npub trait Source { type Frames; }\npub struct Mic;\nimpl Source for Mic { type Frames = crate::analysis::Analyzer; }\n",
            Some(TRACK),
        ),
        ("a rename of a renamed function", "deeper(x);", "\nuse crate::analysis::map_in_order as frames;\nuse self::frames as deeper;\n", Some(&[READ_WITH_BANDS, MAP_IN_ORDER])),
        ("an alias of an alias of a renamed type", "Frames::centroid_track(&self.a, x);", "\nuse crate::analysis::Analyzer as Engine;\ntype Motor = Engine;\ntype Frames = Motor;\n", Some(TRACK)),
    ]);
    assert!(missed.is_empty(), "aliased plants missed:\n{}", missed.join("\n"));
}

/// A trait with a default method that reaches a loop, and an impl of it that adds nothing.
const DEFAULT_FRAMES: &str = "
pub trait Framer { fn frames(&self, x: &[f32]) -> usize { map_in_order(x).len() } }
impl Framer for crate::analysis::Analyzer {}
";

/// `Type::name(..)` and `Self::name(..)` reach a `name` no impl of `Type` holds: one in
/// an impl written on an alias of `Type`, a trait's default method, a blanket impl's. Seen
/// failing with `same_type(n, ty)` replaced by `n == ty` in `resolve_as_written`'s path arm: the
/// first two plants missed. Seen failing with that arm's last line returning nothing: the last
/// three missed.
#[test]
fn a_type_reaches_its_alias_impls_default_methods_and_blanket_impls() {
    let with_self = format!("{DEFAULT_FRAMES}impl crate::analysis::Analyzer {{ pub fn frames_via_self(&self, x: &[f32]) -> usize {{ Self::frames(self, x) }} }}\n");
    let default_frames: &[&str] = &[READ_WITH_BANDS, "ps3300-audio/src/voice.rs Framer::frames", MAP_IN_ORDER];
    let missed = fixture_misses(&[
        (
            "an impl on an alias, called through the type",
            "Analyzer::frames(&self.a, x);",
            "\ntype Frames = crate::analysis::Analyzer;\nimpl Frames { pub fn frames(&self, x: &[f32]) -> usize { map_in_order(x).len() } }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs Frames::frames", MAP_IN_ORDER]),
        ),
        (
            "Self in an impl on an alias",
            "self.a.tracked(x);",
            "\ntype Frames = crate::analysis::Analyzer;\nimpl Frames { pub fn tracked(&self, x: &[f32]) -> usize { Self::centroid_track(self, x).len() } }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs Frames::tracked", "ps3300-audio/src/analysis.rs Analyzer::centroid_track"]),
        ),
        ("a trait's default method", "Analyzer::frames(&self.a, x);", DEFAULT_FRAMES, Some(default_frames)),
        (
            "Self reaching a trait's default method",
            "self.a.frames_via_self(x);",
            with_self.as_str(),
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs Analyzer::frames_via_self", "ps3300-audio/src/voice.rs Framer::frames", MAP_IN_ORDER]),
        ),
        (
            "a blanket impl",
            "Analyzer::framed(&self.a, x);",
            "\npub trait Framed { fn framed(&self, x: &[f32]) -> usize; }\nimpl<T: Sync> Framed for T { fn framed(&self, x: &[f32]) -> usize { map_in_order(x).len() } }\n",
            Some(&[READ_WITH_BANDS, "ps3300-audio/src/voice.rs T::framed", MAP_IN_ORDER]),
        ),
    ]);
    assert!(missed.is_empty(), "plants through a type missed:\n{}", missed.join("\n"));
}

/// A trait with no default and one impl, on `Threaded`, that reaches a loop.
const THREADED: &str = "
pub trait Counts { fn count(x: &[f32]) -> usize; }
pub struct Threaded;
impl Counts for Threaded { fn count(x: &[f32]) -> usize { map_in_order(x).len() } }
";

/// A generic parameter goes to every method of the name whatever its length: one the
/// function, its impl or its trait declares. Seen failing with `|| from.generics.contains(qual)`
/// taken out of `resolve_as_written`: all three plants missed. Seen failing with the impl's and
/// the trait's `Ctx` in `scan` given no generics: the last two missed.
#[test]
fn a_generic_parameter_of_any_length_reaches_every_method_of_the_name() {
    let counted = |via: &'static str| -> Vec<&'static str> { vec![READ_WITH_BANDS, via, "ps3300-audio/src/voice.rs Threaded::count", MAP_IN_ORDER] };
    let (by_fn, by_impl, by_trait) = (counted("ps3300-audio/src/voice.rs count_with"), counted("ps3300-audio/src/voice.rs Counter::total"), counted("ps3300-audio/src/voice.rs Pipe::piped"));
    let missed = fixture_misses(&[
        ("the function's", "count_with::<Threaded>(x);", format!("{THREADED}fn count_with<Frames: Counts>(x: &[f32]) -> usize {{ Frames::count(x) }}\n").as_str(), Some(by_fn.as_slice())),
        (
            "the impl's",
            "Counter(Threaded).total(x);",
            format!("{THREADED}pub struct Counter<Frames>(Frames);\nimpl<Frames: Counts> Counter<Frames> {{ pub fn total(&self, x: &[f32]) -> usize {{ Frames::count(x) }} }}\n").as_str(),
            Some(by_impl.as_slice()),
        ),
        (
            "the trait's",
            "self.a.piped(x);",
            format!("{THREADED}pub trait Pipe<Frames: Counts> {{ fn piped(&self, x: &[f32]) -> usize {{ Frames::count(x) }} }}\nimpl Pipe<Threaded> for crate::analysis::Analyzer {{}}\n").as_str(),
            Some(by_trait.as_slice()),
        ),
    ]);
    assert!(missed.is_empty(), "generic plants missed:\n{}", missed.join("\n"));
}

/// A bare call reaches the function it imports when the calling file has another of the
/// same name that the call cannot see: in another module of the file, or nested in another
/// function. Seen failing with the bare-call arm's `module_level` back to any function of the
/// calling file (`!d.method && d.file == from.file`): both plants missed.
#[test]
fn a_function_of_the_same_name_elsewhere_in_the_file_does_not_hide_the_one_called() {
    let missed = fixture_misses(&[
        (
            "one in another module of the file",
            "map_in_order(x);",
            "\nuse crate::analysis::map_in_order;\npub mod quiet { pub fn map_in_order(x: &[f32]) -> usize { 0 } }\n",
            Some(&[READ_WITH_BANDS, MAP_IN_ORDER]),
        ),
        (
            "one nested in another function",
            "map_in_order(x);",
            "\nuse crate::analysis::map_in_order;\nfn unrelated(x: &[f32]) -> usize { fn map_in_order(x: &[f32]) -> usize { 0 } map_in_order(x) }\n",
            Some(&[READ_WITH_BANDS, MAP_IN_ORDER]),
        ),
    ]);
    assert!(missed.is_empty(), "shadowed plants missed:\n{}", missed.join("\n"));
}

/// A call's argument count holds through a closure passed by reference or written
/// `async`, and through a qualified path with a comma in its generics, so the function it calls
/// is not ruled out by its parameter count. Seen failing with `arity`'s closure arm back to
/// opening only at the bracket, after `,` or after `move`: the first two plants missed. Seen
/// failing with its `<` arm taken out: the third missed.
#[test]
fn an_argument_count_holds_through_closures_and_qualified_paths() {
    let by: &[&str] = &[READ_WITH_BANDS, "ps3300-audio/src/voice.rs frames_by", MAP_IN_ORDER];
    let frames_by = "\nfn frames_by(x: &[f32], f: &dyn Fn(f32, f32) -> f32) -> usize { map_in_order(x).len() }\n";
    let missed = fixture_misses(&[
        ("a closure passed by reference", "frames_by(x, &|a, b| a + b);", frames_by, Some(by)),
        ("an async closure", "frames_by(x, async |a, b| a + b);", frames_by, Some(by)),
        ("a qualified path", "frames_by(<Analyzer as Pick<f32, f32>>::pick(), x);", frames_by, Some(by)),
    ]);
    assert!(missed.is_empty(), "miscounted plants missed:\n{}", missed.join("\n"));
}

/// A workspace crate a manifest names under another key (`audio = { package =
/// "ps3300-audio" }`) is a dependency, and a path through that key reaches it. Seen failing with
/// the manifest read taking the key for the crate (`let name = key;`): the plant missed.
#[test]
fn a_dependency_renamed_in_its_manifest_is_followed() {
    let (sources, mut manifests) = fixture_texts();
    manifests.retain(|(krate, _)| krate != "ps3300-mcp");
    manifests.push(("ps3300-mcp".into(), "[dependencies]\naudio = { package = \"ps3300-audio\", path = \"../ps3300-audio\" }\n".into()));
    let sources = planted(&sources, "crates/ps3300-mcp/src/policy_tools.rs", "fn run_blocking(", "audio::voice::analyze(&[]);", "");
    let hits = live_paths_into_loops(&Index::build(&sources, &manifests));
    let want: Vec<String> = ["ps3300-mcp/src/policy_tools.rs run_blocking", "ps3300-audio/src/voice.rs analyze"].map(String::from).to_vec();
    assert!(hits.contains(&want), "the renamed dependency's path missed {}:\n  found {hits:?}", want.join(" -> "));
}

/// The walker flags a live entry two calls from `analyze_note`, and three from
/// `map_in_order`. Cut `DEPTH` to 0 and this fails.
#[test]
fn the_walk_flags_a_live_entry_that_reaches_a_loop_through_a_helper() {
    let ix = fixture();
    let hits = live_paths_into_loops(&ix);
    let chains: Vec<String> = hits.iter().map(|c| c.join(" -> ")).collect();
    assert!(
        chains.contains(&"ps3300-audio/src/voice.rs LiveVoice::read -> ps3300-audio/src/voice.rs LiveVoice::smooth -> ps3300-audio/src/analysis.rs Analyzer::analyze_note".to_string()),
        "the walker missed LiveVoice::read -> smooth -> analyze_note: {chains:#?}"
    );
    assert!(chains.iter().any(|c| c.ends_with("analysis.rs map_in_order")), "the walker missed map_in_order: {chains:#?}");
    assert_eq!(chains.len(), 2, "read_with_bands, arm, run_blocking and guard_sound_on reach no loop: {chains:#?}");
}

/// The depth cuts nothing off: one more call finds nothing new from any entry or implicitly
/// called method. A walk that still grows at `DEPTH` could hold a loop one call further, unseen.
#[test]
fn every_walk_ends_within_the_depth() {
    let (sources, manifests) = workspace_sources();
    let ix = Index::build(&sources, &manifests);
    for entry in ENTRIES.iter().map(|&e| ix.find(e)).chain(implicit_roots(&ix)) {
        let (at, past) = (ix.walk(entry, DEPTH).len(), ix.walk(entry, DEPTH + 1).len());
        assert_eq!(at, past, "{}'s walk still grows at {DEPTH} calls ({at} functions, {past} one call further): raise DEPTH or tighten the resolution", ix.defs[entry].label());
    }
}

/// The doc at the top says how deep the walk goes, and says what the code does.
#[test]
fn the_doc_says_the_depth_there_is() {
    let says = format!("//! The walk goes `DEPTH` calls deep from each root: {DEPTH}. ");
    assert!(include_str!("live_path_threads.rs").lines().any(|l| l.starts_with(&says)), "the module's doc gives another depth than {DEPTH}");
}

/// The workspace's sources with `code` put first in the body of the one function in `file`
/// whose signature starts with `signature`, and `items` added at the end of `file`.
fn planted(sources: &[(String, String)], file: &str, signature: &str, code: &str, items: &str) -> Texts {
    let mut out = sources.to_vec();
    let (_, text) = out.iter_mut().find(|(p, _)| p == file).unwrap_or_else(|| panic!("{file} is not in the workspace"));
    assert_eq!(text.matches(signature).count(), 1, "{file}: the plant's anchor `{signature}` must occur once");
    let at = text.find(signature).unwrap();
    let open = at + text[at..].find('{').unwrap() + 1;
    text.insert_str(open, code);
    text.push_str(items);
    out
}

/// On the real sources: a call to a loop put into each live entry (in memory; no file
/// changes) is found. The first sits exactly `DEPTH` calls from `LiveVoice::read` through its
/// own methods; the second goes from the guard's watch through a free function and a module
/// path; the third crosses from ps3300-mcp into ps3300-audio through a typed local; the fourth
/// calls `map_in_order` with a turbofish from `consonant_ms`, two calls under `LiveVoice::read`;
/// the fifth calls `centroid_track` there through a `type` alias. A walk that stops one call
/// short of `DEPTH` fails the first; `DEPTH` 0 fails all five. Seen failing with the
/// `&& !turbofish` in `calls`' last branch taken out: the fourth missed. Seen failing with the
/// `Some("type")` arm of `aliases_in` taken out: the fifth missed.
#[test]
fn a_loop_planted_in_the_real_sources_is_found() {
    let (sources, manifests) = workspace_sources();
    let mut helpers = String::from("\nimpl LiveVoice {\n");
    for k in 1..DEPTH {
        let next = if k + 1 < DEPTH { format!("self.planted_{}(x);", k + 1) } else { "Analyzer::new(48_000).centroid_track(x, 0.0, 1.0);".to_string() };
        helpers += &format!("    fn planted_{k}(&self, x: &[f32]) {{ {next} }}\n");
    }
    helpers += "}\n";
    let first = if DEPTH > 1 { "self.planted_1(x);" } else { "Analyzer::new(48_000).centroid_track(x, 0.0, 1.0);" };
    let mut chain: Vec<String> = vec!["ps3300-audio/src/voice.rs LiveVoice::read".to_string()];
    chain.extend((1..DEPTH).map(|k| format!("ps3300-audio/src/voice.rs LiveVoice::planted_{k}")));
    chain.push("ps3300-audio/src/analysis.rs Analyzer::centroid_track".to_string());
    let plants = [
        ("crates/ps3300-audio/src/voice.rs", "pub fn read(&self", first.to_string(), helpers, chain),
        (
            "crates/ps3300-audio/src/guard.rs",
            "pub fn arm(",
            "planted_level(&input);".to_string(),
            "\nfn planted_level(input: &HubInput) -> usize { crate::voice::analyze(&[], 48_000).notes.len() }\n".to_string(),
            ["ps3300-audio/src/guard.rs GuardWatch::arm", "ps3300-audio/src/guard.rs planted_level", "ps3300-audio/src/voice.rs analyze"].map(String::from).to_vec(),
        ),
        (
            "crates/ps3300-mcp/src/policy_tools.rs",
            "fn run_blocking(",
            "let planted = ps3300_audio::analysis::Analyzer::new(48_000); let _ = planted.analyze_note(&[], &window);".to_string(),
            String::new(),
            ["ps3300-mcp/src/policy_tools.rs run_blocking", "ps3300-audio/src/analysis.rs Analyzer::analyze_note"].map(String::from).to_vec(),
        ),
        (
            "crates/ps3300-audio/src/voice.rs",
            "fn consonant_ms(",
            "map_in_order::<f32, (), f32>(&[], 1, || (), |_, &v| v);".to_string(),
            String::new(),
            ["ps3300-audio/src/voice.rs LiveVoice::read", "ps3300-audio/src/voice.rs LiveVoice::read_spectrum", "ps3300-audio/src/voice.rs consonant_ms", "ps3300-audio/src/analysis.rs map_in_order"]
                .map(String::from)
                .to_vec(),
        ),
        (
            "crates/ps3300-audio/src/voice.rs",
            "fn consonant_ms(",
            "type Frames = crate::analysis::Analyzer; let _ = Frames::centroid_track(&Frames::new(48_000), &[], 0.0, 1.0);".to_string(),
            String::new(),
            ["ps3300-audio/src/voice.rs LiveVoice::read", "ps3300-audio/src/voice.rs LiveVoice::read_spectrum", "ps3300-audio/src/voice.rs consonant_ms", "ps3300-audio/src/analysis.rs Analyzer::centroid_track"]
                .map(String::from)
                .to_vec(),
        ),
    ];
    let plants_len = plants.len();
    let mut missed = Vec::new();
    for (file, signature, code, items, want) in plants {
        let ix = Index::build(&planted(&sources, file, signature, &code, &items), &manifests);
        let hits = live_paths_into_loops(&ix);
        if !hits.contains(&want) {
            missed.push(format!("{file}: want {}\n  found {hits:?}", want.join(" -> ")));
        }
    }
    assert!(missed.is_empty(), "{} of {} planted loops not found within {DEPTH} calls:\n{}", missed.len(), plants_len, missed.join("\n"));
}

/// On the real sources: a call to a loop put into `LevelGuard`'s `Drop` (in memory; no
/// file changes) is found, though no live path writes a call to `drop`. Seen failing with
/// `implicit_roots` returning no roots.
#[test]
fn a_loop_planted_in_a_drop_impl_is_found() {
    let (sources, manifests) = workspace_sources();
    let sources = planted(&sources, "crates/ps3300-audio/src/guard.rs", "fn drop(&mut self)", "crate::voice::analyze(&[], 48_000);", "");
    let ix = Index::build(&sources, &manifests);
    let want: Vec<String> = ["ps3300-audio/src/guard.rs LevelGuard::drop", "ps3300-audio/src/voice.rs analyze"].map(String::from).to_vec();
    let hits = implicit_paths_into_loops(&ix);
    assert!(hits.contains(&want), "the walk of implicitly called methods missed {}:\n  found {hits:?}", want.join(" -> "));
}
