//! The oldest Rust a crate builds on is the highest `rust-version` among the packages it reaches
//! in Cargo.lock, since cargo refuses to build a package on an older compiler, and never lower
//! than its own code needs. The library crates share the workspace's rust-version: their code
//! needs 1.89 for the MIDI lock's `File::try_lock`, and nothing they reach needs more.
//! ps3300-app sets its own, the floor eframe, egui and egui_kittest 0.38 declare.
//!
//! Each crate's rust-version is exactly that number. Lower, and cargo refuses the build on the
//! compiler the README names. Higher, and clippy (`clippy::incompatible_msrv`) lets library code
//! call newer APIs, so the libraries stop building on the oldest compiler that could build them.
//! The README states both floors.

use std::path::{Path, PathBuf};

/// The Rust the library code itself needs: `File::try_lock`, stable since Rust 1.89.
const CODE_FLOOR: (u32, u32) = (1, 89);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The major and minor numbers of "1.95" or "1.88.0".
fn major_minor(version: &str) -> (u32, u32) {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or_else(|e| panic!("rust-version {version:?}: {e}")));
    (parts.next().unwrap_or_default(), parts.next().unwrap_or_default())
}

/// The string value of `key` in a manifest's `[package]` (or `[workspace.package]`) table. A key
/// the package takes from the workspace (`rust-version.workspace = true`) has none here.
fn package_field(manifest: &str, key: &str) -> Option<String> {
    let mut table = "";
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            table = line;
        } else if (table == "[package]" || table == "[workspace.package]")
            && let Some(v) = line.strip_prefix(key).and_then(|r| r.trim_start().strip_prefix('='))
        {
            return Some(v.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// The `rust-version` a manifest's `[package]` (or `[workspace.package]`) table declares.
fn rust_version(manifest: &str) -> Option<String> {
    package_field(manifest, "rust-version")
}

/// The workspace's declared floor, which the library crates take.
fn floor() -> String {
    rust_version(&read(&root().join("Cargo.toml"))).expect("Cargo.toml declares rust-version")
}

/// Each workspace member as (package name, its floor): its own rust-version, or the workspace's
/// when it takes that one.
fn member_floors() -> Vec<(String, String)> {
    let workspace = read(&root().join("Cargo.toml"));
    let members = workspace
        .lines()
        .find_map(|l| l.trim().strip_prefix("members")?.trim_start().strip_prefix('=').map(str::to_string))
        .expect("Cargo.toml lists its members on one line");
    let dirs: Vec<&str> = members.split('"').skip(1).step_by(2).collect();
    assert!(!dirs.is_empty(), "no member read from {members:?}");
    dirs.iter()
        .map(|dir| {
            let manifest = read(&root().join(dir).join("Cargo.toml"));
            let name = package_field(&manifest, "name").unwrap_or_else(|| panic!("{dir}/Cargo.toml names no package"));
            (name, rust_version(&manifest).unwrap_or_else(floor))
        })
        .collect()
}

/// One package Cargo.lock pins.
struct Locked {
    name: String,
    version: String,
    /// From a registry; a workspace member has no source.
    registry: bool,
    /// What it depends on, as (name, version); the version is given only when the lock holds
    /// more than one of that name.
    deps: Vec<(String, Option<String>)>,
}

/// Every package Cargo.lock pins, with what each depends on. The lock lists a package's
/// dependencies for every target and every platform, dev-dependencies included.
fn locked_packages() -> Vec<Locked> {
    let lock = read(&root().join("Cargo.lock"));
    lock.split("[[package]]")
        .skip(1)
        .filter_map(|block| {
            let field = |key: &str| block.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(" = \"")?.strip_suffix('"').map(str::to_string));
            let deps = block
                .split_once("dependencies = [")
                .map(|(_, rest)| rest.split(']').next().unwrap_or_default())
                .unwrap_or_default()
                .lines()
                .filter_map(|l| {
                    let entry = l.trim().trim_end_matches(',').trim_matches('"');
                    let mut words = entry.split_whitespace();
                    Some((words.next()?.to_string(), words.next().map(str::to_string)))
                })
                .collect();
            Some(Locked {
                registry: field("source").is_some_and(|s| s.starts_with("registry+")),
                name: field("name")?,
                version: field("version")?,
                deps,
            })
        })
        .collect()
}

/// The registry packages `member` reaches in the lock, itself left out.
fn reached<'a>(lock: &'a [Locked], member: &str) -> Vec<&'a Locked> {
    let find = |name: &str, version: Option<&str>| lock.iter().find(|p| p.name == name && version.is_none_or(|v| p.version == v));
    let mut seen: Vec<&Locked> = Vec::new();
    let mut todo: Vec<&Locked> = find(member, None).into_iter().collect();
    assert!(!todo.is_empty(), "{member} is not in Cargo.lock");
    while let Some(p) = todo.pop() {
        if seen.iter().any(|s| std::ptr::eq(*s, p)) {
            continue;
        }
        seen.push(p);
        for (name, version) in &p.deps {
            let dep = find(name, version.as_deref()).unwrap_or_else(|| panic!("{} depends on {name} {version:?}, not in Cargo.lock", p.name));
            todo.push(dep);
        }
    }
    seen.into_iter().filter(|p| p.registry).collect()
}

/// What one member's locked packages need.
struct Needs {
    member: String,
    /// The member's rust-version.
    floor: String,
    /// The highest rust-version a package it reaches declares.
    highest: (u32, u32),
    /// The packages that declare it.
    by: Vec<String>,
    /// The packages it reaches that cargo has not unpacked in the registry (a platform's or a
    /// target's this machine never built), whose rust-version is not read.
    missing: Vec<String>,
}

/// Per member, what its locked packages need. Read from each package's own manifest in cargo's
/// registry folder; a package cargo has not unpacked is not read, and is listed in
/// [`Needs::missing`]. `None` when there is no registry folder (a vendored build).
fn needs_by_member() -> Option<Vec<Needs>> {
    let dirs = registry_source_dirs();
    if dirs.is_empty() {
        eprintln!("no cargo registry folder found; the locked packages' rust-version is not checked");
        return None;
    }
    Some(needs_in(&dirs))
}

/// [`needs_by_member`] read from the registry folders `dirs`.
fn needs_in(dirs: &[PathBuf]) -> Vec<Needs> {
    let lock = locked_packages();
    let mut read_count = 0;
    let mut out = Vec::new();
    for (member, floor) in member_floors() {
        let mut highest = ((0, 0), Vec::new());
        let mut missing = Vec::new();
        for p in reached(&lock, &member) {
            let Some(manifest) = dirs.iter().map(|d| d.join(format!("{}-{}", p.name, p.version)).join("Cargo.toml")).find(|m| m.is_file()) else {
                missing.push(format!("{} {}", p.name, p.version));
                continue;
            };
            read_count += 1;
            let Some(needs) = rust_version(&read(&manifest)) else { continue };
            let at = major_minor(&needs);
            if at > highest.0 {
                highest = (at, Vec::new());
            }
            if at == highest.0 {
                highest.1.push(format!("{} {} needs {needs}", p.name, p.version));
            }
        }
        out.push(Needs { member, floor, highest: highest.0, by: highest.1, missing });
    }
    assert!(read_count > 0, "no locked package's manifest was found under {dirs:?}");
    out
}

/// Whether one member's floor is no higher than it needs: `Ok(None)` when it is exactly what its
/// code and the packages read need, `Ok(Some(why))` when the member is skipped, `Err(why)` when
/// its floor is off. A floor above what was read is skipped, not failed, when some package it
/// reaches was not read: that package may be the one that needs it.
fn no_higher_than_needed(n: &Needs) -> Result<Option<String>, String> {
    let wanted = n.highest.max(CODE_FLOOR);
    let floor = major_minor(&n.floor);
    if floor > wanted && !n.missing.is_empty() {
        return Ok(Some(format!(
            "{} skipped: its rust-version {} is above the {wanted:?} its code and the packages read need, and these {} packages it reaches are not unpacked in the registry, so what they need is not read: {:?}",
            n.member,
            n.floor,
            n.missing.len(),
            n.missing
        )));
    }
    if floor == wanted {
        Ok(None)
    } else {
        Err(format!("{}'s rust-version is {}; its code needs {CODE_FLOOR:?} and the most its locked packages need is {:#?}", n.member, n.floor, n.by))
    }
}

/// The folders cargo unpacks registry sources into: `$CARGO_HOME/registry/src/<index>/`.
fn registry_source_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cargo")));
    let Some(src) = home.map(|h| h.join("registry").join("src")) else { return Vec::new() };
    std::fs::read_dir(src).map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect()).unwrap_or_default()
}

/// The README's "Requires Rust" line names the workspace's floor first, and every member's floor.
#[test]
fn the_readme_states_the_manifest_s_rust_floor() {
    let floor = floor();
    let readme = read(&root().join("README.md"));
    let line = readme.lines().find(|l| l.starts_with("Requires Rust ")).expect("the README has a \"Requires Rust\" line");
    let stated: Vec<&str> = line.split_whitespace().map(|w| w.trim_end_matches([',', '.', ';'])).filter(|w| w.starts_with("1.")).collect();
    assert_eq!(stated.first().copied(), Some(floor.as_str()), "the README's line {line:?} does not open with Cargo.toml's rust-version {floor}");
    for (member, its) in member_floors() {
        assert!(stated.contains(&its.as_str()), "{member} needs Rust {its}, which the README's line {line:?} does not name");
    }
    assert!(major_minor(&floor) >= CODE_FLOOR, "File::try_lock needs Rust 1.89, the floor is {floor}");
}

/// No crate reaches a locked package that needs a newer Rust than the crate's floor says. A
/// machine with no registry folder (a vendored build) skips the check, saying so.
#[test]
fn the_floor_is_at_least_every_locked_package_s_rust_version() {
    let Some(needs) = needs_by_member() else { return };
    for Needs { member, floor, highest, by, .. } in needs {
        assert!(highest <= major_minor(&floor), "{member}'s rust-version is {floor}, under what these locked packages need: {by:#?}");
    }
}

/// Each crate's floor is no higher than its code and the packages it reaches need, so clippy holds
/// library code to the oldest compiler that builds it. A member whose floor only a package not
/// unpacked here could explain is skipped, and the output says so ([`no_higher_than_needed`]).
/// Seen failing with the workspace at 1.95: ps3300-core's floor read 1.95 where 1.89 is all it
/// needs.
#[test]
fn each_crate_s_floor_is_no_higher_than_it_needs() {
    let Some(needs) = needs_by_member() else { return };
    for n in &needs {
        match no_higher_than_needed(n) {
            Ok(None) => {}
            Ok(Some(skipped)) => eprintln!("{skipped}"),
            Err(wrong) => panic!("{wrong}"),
        }
    }
}

/// A member that reaches a package the registry folder lacks is skipped, saying which, when its
/// floor is above what the packages read need, and not failed: the package not read may be the
/// one that sets it. The folder here holds one package's manifest alone, so ps3300-app's 1.95,
/// which eframe and egui set, is explained by nothing read. Seen failing with the skip taken out
/// of `no_higher_than_needed`: ps3300-app's rust-version 1.95 failed against the 1.89 its code
/// needs.
#[test]
fn a_member_reaching_a_package_not_unpacked_is_skipped_and_says_so() {
    let lock = locked_packages();
    let first = reached(&lock, "ps3300-core").into_iter().next().expect("ps3300-core reaches a registry package");
    let dir = std::env::temp_dir().join(format!("ps3300-rust-floor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let unpacked = dir.join(format!("{}-{}", first.name, first.version));
    std::fs::create_dir_all(&unpacked).unwrap();
    std::fs::write(unpacked.join("Cargo.toml"), format!("[package]\nname = \"{}\"\nversion = \"{}\"\nrust-version = \"1.60\"\n", first.name, first.version)).unwrap();
    let needs = needs_in(std::slice::from_ref(&dir));
    let _ = std::fs::remove_dir_all(&dir);
    let app = needs.iter().find(|n| n.member == "ps3300-app").expect("ps3300-app is a member");
    assert!(major_minor(&app.floor) > CODE_FLOOR && !app.missing.is_empty(), "the case this test is for: {} with {} missing", app.floor, app.missing.len());
    for n in &needs {
        let found = no_higher_than_needed(n);
        assert!(found.is_ok(), "{found:?}");
    }
    let said = no_higher_than_needed(app).unwrap().expect("ps3300-app is skipped");
    assert!(said.starts_with("ps3300-app skipped") && said.contains("not unpacked"), "{said}");
}
