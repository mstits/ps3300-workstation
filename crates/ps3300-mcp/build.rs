//! Embed the source revision at compilation. Packaging may happen in a different checkout.
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").current_dir(root).env("GIT_OPTIONAL_LOCKS", "0")
        .args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn source(root: &Path, out: &mut impl Write) -> Option<String> {
    // A source export nested under some other project must not inherit its revision.
    if !root.join(".git").exists() {
        return None;
    }
    let head = git(root, &["rev-parse", "--verify", "HEAD"])?;
    if !matches!(head.len(), 40 | 64) || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // Watch both the worktree's HEAD and the branch it names. A commit can change
    // the identity without changing a single file in this crate.
    let branch = git(root, &["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "index", "packed-refs"].into_iter().chain(branch.as_deref()) {
        let path = root.join(git(root, &["rev-parse", "--git-path", name])?);
        if path.exists() {
            writeln!(out, "cargo::rerun-if-changed={}", path.display()).unwrap();
        }
    }
    for name in git(root, &["ls-tree", "--name-only", "HEAD"])?.lines() {
        writeln!(out, "cargo::rerun-if-changed={}", root.join(name).display()).unwrap();
    }
    let changes = git(root, &["status", "--porcelain=v1", "--untracked-files=normal"])?;
    Some(if changes.is_empty() { format!("g{head}") } else { format!("g{head}.dirty.{}", stamp()) })
}

// Two builds of unpublished changes must not silently identify as the same clean release.
fn stamp() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    // Cargo build directives only. This runs in the build process, never on the MCP stream.
    let mut out = std::io::stdout().lock();
    let source = source(root, &mut out).unwrap_or_else(|| format!("unversioned.{}", stamp()));
    let version = env!("CARGO_PKG_VERSION");
    let join = if version.contains('+') { "." } else { "+" };
    writeln!(out, "cargo::rustc-env=PS3300_SOURCE_VERSION={version}{join}{source}").unwrap();
}
