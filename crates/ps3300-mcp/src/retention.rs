//! The disk budget for what the workstation writes on its own: take recordings, search trial
//! logs and program slot backups, each under the app data directory.
//!
//! A sweep walks the three folders, adds up what they hold and, when the total is over the
//! budget, picks the oldest files to remove until it is under. By default it only reports what
//! it would remove; it removes only when the user's config turns removal on (`PS3300_SWEEP=remove`)
//! or a test asks for it. Every removal is logged with its path, size and age.
//!
//! A take's send log (`<name>_sends.json`, [`crate::send_log_file`]) goes with the last of its
//! takes: `<name>.wav`, or `<name>_synth.wav` and `<name>_mic.wav`, the letters' case ignored. No
//! other file is picked for room the send logs take, those too new to go included: takes, search
//! logs go until the rest fit with every send log left out, then the oldest send logs
//! until all fit, one whose take is already gone among them. When only send logs too new to go keep
//! the folders over the budget, nothing goes and the sweep's log says so.
//!
//! What a sweep never removes:
//! - a file modified within [`Policy::min_age`];
//! - every program backup, including the first image of a slot;
//! - a session recording (anything under `recordings/sessions/`): its manifest and stems only
//!   make sense together;
//! - anything it does not know: a recording that is not `.wav` or a send log, a search log that is
//!   not `.jsonl`, a backup whose name is not `<slot>-<unix ms>.syx`, a symlink, or a file below
//!   [`MAX_DEPTH`] folders.
//!
//! Those still count toward the total, so a report that cannot get under the budget says so.
//!
//! The sweep plans first and removes after; a file that changed between the two (a take saved
//! again under the same name) is kept and logged. The sweep runs once at startup on a thread of
//! its own and is not run twice at once.
//!
//! Between sweeps, each path that writes a recording adds up the three folders together with
//! [`usage`] and, once they are over the budget, logs a warning ([`Usage::report`]): capture_last
//! and record_session's stop also say so in their results under disk_budget; a measuring take's
//! save_wav keeps it in the take (`measure::Take::disk_budget`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

/// Environment variable with the budget in MiB.
pub const BUDGET_ENV: &str = "PS3300_DISK_BUDGET_MB";
/// Environment variable that turns removal on when it reads `remove`. Unset, or anything else,
/// the sweep only reports.
pub const SWEEP_ENV: &str = "PS3300_SWEEP";
/// The budget with no config: 2 GiB, about 186 minutes of mono 32-bit float takes at 48 kHz
/// (192,000 bytes a second).
pub const DEFAULT_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Files modified more recently than this are never removed.
pub const DEFAULT_MIN_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// How deep a sweep looks below each folder.
pub const MAX_DEPTH: usize = 8;
/// "Would remove" lines a report-only sweep logs; the rest are counted.
const LISTED: usize = 20;

/// Which of the workstation's folders a file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Recording,
    SearchLog,
    Backup,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Recording => "recording",
            Kind::SearchLog => "search log",
            Kind::Backup => "slot backup",
        }
    }
}

/// One folder the budget covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub kind: Kind,
    pub dir: PathBuf,
}

/// What a sweep may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// What the folders together may hold.
    pub budget_bytes: u64,
    /// Files modified more recently than this are never removed.
    pub min_age: Duration,
    /// Remove the files picked; false only reports them.
    pub remove: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self { budget_bytes: DEFAULT_BUDGET_BYTES, min_age: DEFAULT_MIN_AGE, remove: false }
    }
}

impl Policy {
    /// The policy the user's config sets: [`BUDGET_ENV`] when it is set, else the Disk budget the
    /// process launched with (`ps3300_core::settings::launch`), and [`SWEEP_ENV`]. A budget that
    /// does not parse is logged and the default is used.
    pub fn from_env() -> Self {
        let budget = std::env::var(BUDGET_ENV).ok();
        let saved = ps3300_core::settings::launch().and_then(|s| s.disk_budget_mb);
        let sweep = std::env::var(SWEEP_ENV).ok();
        Self::from_sources(budget.as_deref(), saved, sweep.as_deref())
    }

    /// [`Self::from_values`], with the saved budget in MiB standing in for a variable that is not
    /// set or is blank.
    fn from_sources(budget_mb: Option<&str>, saved_mb: Option<u64>, sweep: Option<&str>) -> Self {
        let mut policy = Self::from_values(budget_mb, sweep);
        if budget_mb.is_none_or(|t| t.trim().is_empty())
            && let Some(mb) = saved_mb
        {
            policy.budget_bytes = mb.saturating_mul(1024 * 1024);
        }
        policy
    }

    fn from_values(budget_mb: Option<&str>, sweep: Option<&str>) -> Self {
        let mut policy = Self::default();
        if let Some(text) = budget_mb.map(str::trim).filter(|t| !t.is_empty()) {
            match text.parse::<u64>() {
                Ok(mb) => policy.budget_bytes = mb.saturating_mul(1024 * 1024),
                Err(e) => tracing::warn!("{BUDGET_ENV}={text:?} is not a whole number of MiB ({e}); the disk budget stays {} MiB", DEFAULT_BUDGET_BYTES / (1024 * 1024)),
            }
        }
        policy.remove = sweep.is_some_and(|s| s.trim().eq_ignore_ascii_case("remove"));
        policy
    }
}

/// The three folders under the app data directory. Empty when the system names no data directory.
pub fn default_areas() -> Vec<Area> {
    let Some(app) = ps3300_core::paths::app_data_dir() else { return Vec::new() };
    areas_under(&app)
}

pub(crate) fn areas_under(app: &Path) -> Vec<Area> {
    vec![
        Area { kind: Kind::Recording, dir: app.join("recordings") },
        Area { kind: Kind::SearchLog, dir: app.join("search") },
        Area { kind: Kind::Backup, dir: app.join("backups") },
    ]
}

/// One file a sweep found.
#[derive(Debug, Clone)]
struct Found {
    path: PathBuf,
    kind: Kind,
    bytes: u64,
    modified: SystemTime,
    /// May be picked: a kind the sweep knows, old enough, not kept for its slot or its session.
    removable: bool,
}

/// What each folder holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AreaUse {
    pub kind: Kind,
    pub dir: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

/// A file picked for removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Picked {
    pub path: PathBuf,
    pub kind: Kind,
    pub bytes: u64,
    pub age_days: u64,
    #[serde(skip)]
    modified: SystemTime,
}

/// A sweep's plan: what the folders hold and what it would remove to get under the budget.
#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub budget_bytes: u64,
    pub total_bytes: u64,
    pub areas: Vec<AreaUse>,
    /// Oldest first, each take followed by the send log that goes with it, then the logs that go
    /// on their own.
    pub picked: Vec<Picked>,
    /// What the folders would hold once the picked files are gone.
    pub after_bytes: u64,
    /// How much of that is send logs.
    pub after_send_log_bytes: u64,
    /// All protected program backups, including older images of the same slot.
    pub kept_backups: usize,
    /// Folders or files that could not be read.
    pub errors: Vec<String>,
}

impl Plan {
    pub fn over_budget(&self) -> bool {
        self.total_bytes > self.budget_bytes
    }

    /// Why the folders stay over the budget once the picked files are gone; `None` when they do not.
    fn stays_over(&self) -> Option<String> {
        if self.after_bytes <= self.budget_bytes {
            return None;
        }
        let mut why = format!(
            "without the files it keeps (new ones, all program backups, session recordings) it stays over at {}",
            mib(self.after_bytes)
        );
        if self.after_bytes - self.after_send_log_bytes <= self.budget_bytes {
            why += &format!(", {} of it send logs it keeps; no other file goes for their room", mib(self.after_send_log_bytes));
        }
        Some(why)
    }
}

/// What a sweep did.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub plan: Plan,
    /// Whether removal was on.
    pub removing: bool,
    pub removed: Vec<PathBuf>,
    pub removed_bytes: u64,
    /// Picked, then kept: changed since the plan, or the removal failed.
    pub kept: Vec<String>,
}

/// Walk `areas` and plan the removals `policy` allows, as of `now`.
pub fn plan(areas: &[Area], policy: &Policy, now: SystemTime) -> Plan {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    let mut uses = Vec::new();
    for area in areas {
        let before = found.len();
        walk(area, &area.dir, 0, &mut found, &mut errors);
        let mine = &found[before..];
        uses.push(AreaUse { kind: area.kind, dir: area.dir.clone(), files: mine.len(), bytes: mine.iter().map(|f| f.bytes).sum() });
    }
    let kept_backups = found.iter().filter(|f| f.kind == Kind::Backup && slot_of(&f.path).is_some()).count();
    let total_bytes: u64 = found.iter().map(|f| f.bytes).sum();
    let mut candidates: Vec<&Found> =
        found.iter().filter(|f| f.removable && now.duration_since(f.modified).is_ok_and(|age| age >= policy.min_age)).collect();
    candidates.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.path.cmp(&b.path)));
    let is_send_log = |f: &&Found| send_log_name(f.kind, &f.path).is_some();
    let (mut logs, others): (Vec<&Found>, Vec<&Found>) = candidates.into_iter().partition(is_send_log);
    let mut standing: HashSet<&Path> = found.iter().map(|f| f.path.as_path()).collect();
    let mut after_bytes = total_bytes;
    // Every send log still there, those that may not go yet included.
    let mut after_send_log_bytes: u64 = found.iter().filter(is_send_log).map(|f| f.bytes).sum();
    let mut picked = Vec::new();
    let mut pick = |f: &Found| {
        let age_days = now.duration_since(f.modified).map_or(0, |d| d.as_secs() / 86_400);
        picked.push(Picked { path: f.path.clone(), kind: f.kind, bytes: f.bytes, age_days, modified: f.modified });
        f.bytes
    };
    for f in others {
        // The send logs are left out: no other file goes for the room they take.
        if after_bytes - after_send_log_bytes <= policy.budget_bytes {
            break;
        }
        after_bytes -= pick(f);
        standing.remove(f.path.as_path());
        logs.retain(|l| {
            let goes_too = goes_with(&l.path, &f.path) && !standing.iter().any(|t| goes_with(&l.path, t));
            if goes_too {
                let bytes = pick(l);
                after_bytes -= bytes;
                after_send_log_bytes -= bytes;
            }
            !goes_too
        });
    }
    for l in logs {
        if after_bytes <= policy.budget_bytes {
            break;
        }
        let bytes = pick(l);
        after_bytes -= bytes;
        after_send_log_bytes -= bytes;
    }
    Plan { budget_bytes: policy.budget_bytes, total_bytes, areas: uses, picked, after_bytes, after_send_log_bytes, kept_backups, errors }
}

/// Remove what `plan` picked, when `remove` is set; else report it only. A file whose size or
/// modified time is no longer what the plan saw is kept. The check and the removal are still two
/// steps: a file saved again between them is removed with its new contents. That window is one
/// file's check and removal (not measured), against a file at least [`Policy::min_age`] old.
pub fn apply(plan: Plan, remove: bool) -> Report {
    let mut report = Report { removing: remove, removed: Vec::new(), removed_bytes: 0, kept: Vec::new(), plan };
    if !remove {
        return report;
    }
    let mut kept_takes: HashSet<&Path> = HashSet::new();
    for p in &report.plan.picked {
        // A log stays with a take that stays.
        if let Some(take) = kept_takes.iter().find(|t| p.kind == Kind::Recording && goes_with(&p.path, t)) {
            let why = format!("{} kept with its take {}", p.path.display(), take.display());
            tracing::info!("disk budget: {why}");
            report.kept.push(why);
            continue;
        }
        let same = std::fs::symlink_metadata(&p.path).is_ok_and(|m| m.is_file() && m.len() == p.bytes && m.modified().ok() == Some(p.modified));
        if !same {
            kept_takes.insert(&p.path);
            let why = format!("{} changed since the sweep looked at it; kept", p.path.display());
            tracing::info!("disk budget: {why}");
            report.kept.push(why);
            continue;
        }
        match std::fs::remove_file(&p.path) {
            Ok(()) => {
                tracing::info!("disk budget: removed {} ({}, {} bytes, {} days old)", p.path.display(), p.kind.name(), p.bytes, p.age_days);
                report.removed_bytes += p.bytes;
                report.removed.push(p.path.clone());
            }
            Err(e) => {
                kept_takes.insert(&p.path);
                let why = format!("{} could not be removed ({e}); kept", p.path.display());
                tracing::warn!("disk budget: {why}");
                report.kept.push(why);
            }
        }
    }
    report
}

/// Plan and apply in one go, and log what was found.
pub fn sweep(areas: &[Area], policy: &Policy, now: SystemTime) -> Report {
    let report = apply(plan(areas, policy, now), policy.remove);
    log(&report);
    report
}

/// Run [`sweep`] on the default folders with the user's config, on a thread of its own.
pub fn sweep_at_startup() {
    let spawned = std::thread::Builder::new().name("ps3300-disk-budget".into()).spawn(|| {
        let areas = default_areas();
        if areas.is_empty() {
            tracing::warn!("disk budget: no data directory on this system, so nothing was checked");
            return;
        }
        sweep(&areas, &Policy::from_env(), SystemTime::now());
    });
    if let Err(e) = spawned {
        tracing::warn!("disk budget: the sweep's thread did not start ({e}); nothing was checked");
    }
}

/// What the folders a budget covers hold now, against it, without planning: for a tool that has
/// just written into one of them (capture_last, a take's save_wav, a session's stems) to say so
/// once the budget is used up. The budget is for the folders together, so the caller passes every
/// one of them, not only the folder it wrote to.
#[derive(Debug, Clone, Serialize)]
pub struct Usage {
    pub budget_bytes: u64,
    /// What every folder holds together.
    pub used_bytes: u64,
    pub areas: Vec<AreaUse>,
    /// Folders or files that could not be read; what they hold is not counted.
    pub errors: Vec<String>,
}

/// Walk `areas` and add up what each holds, against `budget_bytes`.
pub fn usage(areas: &[Area], budget_bytes: u64) -> Usage {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    let mut uses = Vec::new();
    for area in areas {
        let before = found.len();
        walk(area, &area.dir, 0, &mut found, &mut errors);
        let mine = &found[before..];
        uses.push(AreaUse { kind: area.kind, dir: area.dir.clone(), files: mine.len(), bytes: mine.iter().map(|f| f.bytes).sum() });
    }
    Usage { budget_bytes, used_bytes: uses.iter().map(|a| a.bytes).sum(), areas: uses, errors }
}

impl Usage {
    pub fn over_budget(&self) -> bool {
        self.used_bytes > self.budget_bytes
    }

    /// What `tool`, having just written into the folders, adds to its result under disk_budget
    /// once they hold more than the budget: the total, the recordings alone, each folder and a
    /// warning, which is logged too, on the calling thread. `None` while under.
    pub fn report(&self, tool: &str) -> Option<serde_json::Value> {
        if !self.over_budget() {
            return None;
        }
        let held: Vec<String> = self.areas.iter().map(|a| format!("{} {} in {} files ({})", a.kind.name(), mib(a.bytes), a.files, a.dir.display())).collect();
        let warning = format!(
            "the folders the disk budget covers hold {} together, over the disk budget of {}: {}. Nothing is removed unless \
             {SWEEP_ENV}=remove is set, and then only at startup and only files a week old or more; {BUDGET_ENV} sets the \
             budget in MiB",
            mib(self.used_bytes),
            mib(self.budget_bytes),
            held.join(", ")
        );
        tracing::warn!("{tool}: {warning}");
        let recordings: u64 = self.areas.iter().filter(|a| a.kind == Kind::Recording).map(|a| a.bytes).sum();
        let mut v = serde_json::json!({
            "used_bytes": self.used_bytes,
            "budget_bytes": self.budget_bytes,
            "recordings_bytes": recordings,
            "folders": self.areas,
            "warning": warning,
        });
        if !self.errors.is_empty() {
            v["not_read"] = serde_json::json!(self.errors);
        }
        Some(v)
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn log(report: &Report) {
    let plan = &report.plan;
    for e in &plan.errors {
        tracing::warn!("disk budget: {e}");
    }
    let held: Vec<String> = plan.areas.iter().map(|a| format!("{} {} in {} files ({})", a.kind.name(), mib(a.bytes), a.files, a.dir.display())).collect();
    if !plan.over_budget() {
        tracing::info!("disk budget: {} of {} used; {}", mib(plan.total_bytes), mib(plan.budget_bytes), held.join(", "));
        return;
    }
    let picked_bytes: u64 = plan.picked.iter().map(|p| p.bytes).sum();
    tracing::warn!(
        "disk budget: {} used, over the {} budget; {}. {} files ({}) are old enough to go{}",
        mib(plan.total_bytes),
        mib(plan.budget_bytes),
        held.join(", "),
        plan.picked.len(),
        mib(picked_bytes),
        plan.stays_over().map(|why| format!("; {why}")).unwrap_or_default()
    );
    if report.removing {
        tracing::info!("disk budget: removed {} files ({})", report.removed.len(), mib(report.removed_bytes));
    } else {
        for p in plan.picked.iter().take(LISTED) {
            tracing::info!("disk budget: would remove {} ({}, {} bytes, {} days old)", p.path.display(), p.kind.name(), p.bytes, p.age_days);
        }
        if plan.picked.len() > LISTED {
            tracing::info!("disk budget: and {} more", plan.picked.len() - LISTED);
        }
        tracing::info!("disk budget: nothing was removed; set {SWEEP_ENV}=remove to remove them, or {BUDGET_ENV} to change the budget");
    }
}

/// Add every file under `dir` (in `area`) to `found`, `depth` folders below the area.
fn walk(area: &Area, dir: &Path, depth: usize, found: &mut Vec<Found>, errors: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && depth == 0 => return,
        Err(e) => {
            errors.push(format!("{} could not be read ({e})", dir.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() {
            if depth + 1 < MAX_DEPTH {
                walk(area, &path, depth + 1, found, errors);
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        let in_sessions = area.kind == Kind::Recording && path.strip_prefix(&area.dir).is_ok_and(|rel| rel.starts_with("sessions"));
        let known = match area.kind {
            Kind::Recording => (ext.as_deref() == Some("wav") || send_log_name(area.kind, &path).is_some()) && !in_sessions,
            Kind::SearchLog => ext.as_deref() == Some("jsonl"),
            Kind::Backup => false,
        };
        let modified = meta.modified().unwrap_or_else(|_| SystemTime::now());
        found.push(Found { path, kind: area.kind, bytes: meta.len(), modified, removable: known });
    }
}

/// The `<name>` of the send log at `path`, `None` for a file that is no send log.
fn send_log_name(kind: Kind, path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?.strip_suffix(crate::send_log_file::SUFFIX)?;
    (kind == Kind::Recording).then_some(name)
}

/// Whether `take` is a take of the send log at `log`, in the same folder: `<name>.wav`, or one of the
/// two files input both writes. The letters' case is ignored, since a take may be saved as
/// `riff.WAV`, and macOS disks take `Riff.wav` and `riff.wav` for one file.
fn goes_with(log: &Path, take: &Path) -> bool {
    let Some(name) = send_log_name(Kind::Recording, log) else { return false };
    let wav = take.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    let of_name = |stem: &str| ["", "_synth", "_mic"].iter().any(|input| stem.eq_ignore_ascii_case(&format!("{name}{input}")));
    wav && log.parent() == take.parent() && take.file_stem().and_then(|s| s.to_str()).is_some_and(of_name)
}

/// The slot a backup holds, from its name `<slot>-<unix ms>.syx` (`B-03-1765000000000.syx`).
fn slot_of(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let (slot, ms) = stem.rsplit_once('-')?;
    (!slot.is_empty() && !ms.is_empty() && ms.bytes().all(|b| b.is_ascii_digit())).then(|| slot.to_string())
}


#[cfg(test)]
mod tests {
    use super::*;

    /// A temp folder of its own for each test, named by the caller's tag.
    fn dir(tag: &str) -> PathBuf {
        let d = ps3300_core::test_dir::fresh(&format!("retention-{tag}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Write `bytes` bytes at `path`, modified `days` days before `now`.
    fn file(path: &Path, bytes: usize, days: u64, now: SystemTime) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0u8; bytes]).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(now - Duration::from_secs(days * 86_400)).unwrap();
    }

    fn areas(root: &Path) -> Vec<Area> {
        vec![
            Area { kind: Kind::Recording, dir: root.join("recordings") },
            Area { kind: Kind::SearchLog, dir: root.join("search") },
            Area { kind: Kind::Backup, dir: root.join("backups") },
        ]
    }

    fn removing(budget_bytes: u64) -> Policy {
        Policy { budget_bytes, min_age: DEFAULT_MIN_AGE, remove: true }
    }

    /// Even at a zero budget, keep the first image and every intermediate revision.
    #[test]
    fn a_sweep_keeps_every_backup_of_each_slot() {
        let now = SystemTime::now();
        let root = dir("oldest");
        let rec = root.join("recordings");
        let back = root.join("backups");
        file(&back.join("A-01-1000.syx"), 100, 300, now);
        file(&back.join("A-01-2000.syx"), 100, 200, now);
        file(&back.join("A-01-3000.syx"), 100, 100, now);
        file(&back.join("B-02-1500.syx"), 100, 400, now);
        file(&rec.join("hum/old.wav"), 1000, 90, now);
        file(&rec.join("older.wav"), 1000, 120, now);
        file(&rec.join("new.wav"), 1000, 1, now);
        file(&rec.join("notes.txt"), 1000, 500, now);
        file(&rec.join("sessions/s1/synth.wav"), 1000, 600, now);
        file(&root.join("search/run-1.jsonl"), 500, 60, now);

        let report = sweep(&areas(&root), &removing(0), now);
        let gone: Vec<String> = report.removed.iter().map(|p| p.strip_prefix(&root).unwrap().display().to_string()).collect();
        assert_eq!(gone, ["recordings/older.wav", "recordings/hum/old.wav", "search/run-1.jsonl"]);
        for original in ["backups/A-01-1000.syx", "backups/A-01-2000.syx"] {
            assert!(root.join(original).exists(), "{original} was lost");
        }
        for kept in ["backups/A-01-3000.syx", "backups/B-02-1500.syx", "recordings/new.wav", "recordings/notes.txt", "recordings/sessions/s1/synth.wav"] {
            assert!(root.join(kept).exists(), "{kept} was kept");
        }
        assert_eq!(report.plan.kept_backups, 4);
        assert_eq!(report.removed_bytes, 2500);
        assert_eq!(report.plan.total_bytes, 5900);
        assert!(report.plan.after_bytes > report.plan.budget_bytes, "what it keeps is still over a zero budget");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The budget stops the removals: only what it takes to get under goes, oldest first, and a
    /// folder under budget loses nothing.
    #[test]
    fn a_sweep_stops_once_under_the_budget() {
        let now = SystemTime::now();
        let root = dir("budget");
        let rec = root.join("recordings");
        for (i, days) in [40u64, 30, 20, 10].iter().enumerate() {
            file(&rec.join(format!("take-{i}.wav")), 1000, *days, now);
        }
        let report = sweep(&areas(&root), &removing(2500), now);
        assert_eq!(report.removed, [rec.join("take-0.wav"), rec.join("take-1.wav")]);
        assert_eq!(report.plan.after_bytes, 2000);
        let report = sweep(&areas(&root), &removing(2500), now);
        assert!(report.removed.is_empty() && !report.plan.over_budget());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A send log goes with the last of its takes, and no take goes for the room a log would give.
    /// Takes that fit without the logs all stay, and the oldest logs go instead. A log whose
    /// partner take stays, stays; one whose take is already gone goes on its own; one with a take
    /// saved again since the plan stays with it. Seen failing with takes and logs picked by age
    /// alone, and with the logs not known to the sweep: "the takes fit without the logs, left:
    /// ["a.wav"], right: ["a_sends.json"]" both times.
    #[test]
    fn a_send_log_goes_with_its_take_and_never_costs_one() {
        let now = SystemTime::now();
        let root = dir("send-logs");
        let rec = root.join("recordings");
        let names = |paths: &[PathBuf]| -> Vec<String> { paths.iter().map(|p| p.strip_prefix(&rec).unwrap().display().to_string()).collect() };
        file(&rec.join("a.wav"), 1000, 90, now);
        file(&rec.join("a_sends.json"), 600, 80, now);
        file(&rec.join("pair_synth.wav"), 1000, 70, now);
        file(&rec.join("pair_mic.wav"), 1000, 60, now);
        file(&rec.join("pair_sends.json"), 600, 70, now);
        file(&rec.join("late.wav"), 1000, 30, now);
        let at = |budget: u64| names(&plan(&areas(&root), &removing(budget), now).picked.into_iter().map(|p| p.path).collect::<Vec<_>>());
        assert_eq!(at(4600), ["a_sends.json"], "the takes fit without the logs");
        assert_eq!(at(4000), ["a_sends.json", "pair_sends.json"], "both logs, and still no take");
        assert_eq!(at(3700), ["a.wav", "a_sends.json"], "a take that has to go takes its log");
        assert_eq!(at(2700), ["a.wav", "a_sends.json", "pair_synth.wav"], "the pair's log stays with the mic");
        assert_eq!(at(1500), ["a.wav", "a_sends.json", "pair_synth.wav", "pair_mic.wav", "pair_sends.json"]);

        std::fs::remove_file(rec.join("a.wav")).unwrap();
        assert_eq!(at(4000), ["a_sends.json"], "a log whose take is gone");

        let old = plan(&areas(&root), &removing(1000), now);
        file(&rec.join("pair_mic.wav"), 1200, 0, now);
        let report = apply(old, true);
        assert_eq!(names(&report.removed), ["pair_synth.wav", "a_sends.json"]);
        assert!(rec.join("pair_sends.json").exists(), "the log of a take saved again: {:?}", report.kept);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Send logs too new to go take no other file with them: an old take that fits the budget without
    /// them stays, and with nothing else to remove the sweep removes nothing and says why. Once the
    /// takes alone are over the budget, takes go until they fit alone, and no further. Seen failing
    /// with only the logs old enough to go left out: "left: ["old.wav"], right: []".
    #[test]
    fn a_send_log_too_new_to_go_never_costs_a_take() {
        let now = SystemTime::now();
        let root = dir("new-send-logs");
        let rec = root.join("recordings");
        file(&rec.join("old.wav"), 1000, 90, now);
        for i in 0..5 {
            file(&rec.join(format!("new-{i}_sends.json")), 600, 1, now);
        }
        let at = |budget: u64| plan(&areas(&root), &removing(budget), now);
        let names = |p: &Plan| -> Vec<String> { p.picked.iter().map(|p| p.path.file_name().unwrap().to_str().unwrap().to_string()).collect() };
        let kept = at(2000);
        assert_eq!(names(&kept), Vec::<String>::new());
        assert_eq!((kept.after_bytes, kept.after_send_log_bytes), (4000, 3000));
        let why = kept.stays_over().unwrap();
        assert!(why.contains("send logs it keeps"), "{why}");

        file(&rec.join("older.wav"), 1500, 100, now);
        file(&rec.join("older_sends.json"), 600, 100, now);
        assert_eq!(names(&at(2500)), ["older_sends.json"], "both takes fit without the logs, and the one old log goes");
        assert_eq!(names(&at(2000)), ["older.wav", "older_sends.json"], "one take too many, and its log");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A take saved as `riff.WAV` has its log all the same, in the plan and at the removal. Seen
    /// failing with the takes looked up as `<name>.wav`: "left: ["riff.WAV"], right: ["riff.WAV",
    /// "riff_sends.json"]".
    #[test]
    fn a_send_log_goes_with_a_take_whatever_its_letters_case() {
        let now = SystemTime::now();
        let root = dir("send-log-case");
        let rec = root.join("recordings");
        file(&rec.join("riff.WAV"), 1000, 90, now);
        file(&rec.join(crate::send_log_file::path_beside("riff.WAV")), 600, 90, now);
        file(&rec.join("b.wav"), 1000, 20, now);
        let old = plan(&areas(&root), &removing(1700), now);
        let names: Vec<_> = old.picked.iter().map(|p| p.path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["riff.WAV", "riff_sends.json"]);
        // Saved again after the plan, the take stays and so does its log.
        file(&rec.join("riff.WAV"), 1200, 0, now);
        let report = apply(old, true);
        assert!(report.removed.is_empty() && rec.join("riff_sends.json").exists(), "{:?}", report.kept);
        let _ = std::fs::remove_dir_all(&root);

        let log = Path::new("r/Riff_sends.json");
        for (take, its) in [("r/riff.wav", true), ("r/RIFF_MIC.Wav", true), ("r/riff_synth.wav", true), ("r/riff2.wav", false), ("r/riff.flac", false), ("q/riff.wav", false)] {
            assert_eq!(goes_with(log, Path::new(take)), its, "{take}");
        }
    }

    /// With removal off (the default, and any config but "remove"), a sweep over budget names
    /// what it would remove and removes nothing.
    #[test]
    fn a_sweep_only_reports_unless_removal_is_turned_on() {
        let now = SystemTime::now();
        let root = dir("dry");
        file(&root.join("recordings/old.wav"), 1000, 100, now);
        file(&root.join("search/old.jsonl"), 1000, 100, now);
        let policy = Policy { budget_bytes: 0, ..Policy::from_values(None, None) };
        assert!(!policy.remove, "removal is off with no config");
        let report = sweep(&areas(&root), &policy, now);
        assert_eq!(report.plan.picked.len(), 2);
        assert!(report.removed.is_empty() && !report.removing);
        assert!(root.join("recordings/old.wav").exists() && root.join("search/old.jsonl").exists());
        for (budget, sweep, want) in [
            (Some("100"), Some("remove"), (100 * 1024 * 1024, true)),
            (Some(" 5 "), Some("REMOVE"), (5 * 1024 * 1024, true)),
            (Some("lots"), Some("yes"), (DEFAULT_BUDGET_BYTES, false)),
            (None, Some("report"), (DEFAULT_BUDGET_BYTES, false)),
        ] {
            let p = Policy::from_values(budget, sweep);
            assert_eq!((p.budget_bytes, p.remove), want, "{budget:?} {sweep:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The budget is the variable's when it is set and not blank, else the Disk budget saved in the
    /// settings the process launched with, else 2 GiB; a variable that does not parse keeps the
    /// default, as before there were settings.
    #[test]
    fn the_budget_is_the_variable_s_else_the_saved_one() {
        let mib = 1024 * 1024;
        for (env, saved, want) in [
            (None, Some(512), 512 * mib),
            (Some("  "), Some(512), 512 * mib),
            (Some("100"), Some(512), 100 * mib),
            (Some("lots"), Some(512), DEFAULT_BUDGET_BYTES),
            (None, None, DEFAULT_BUDGET_BYTES),
        ] {
            assert_eq!(Policy::from_sources(env, saved, None).budget_bytes, want, "{env:?} {saved:?}");
        }
    }

    /// A file saved again between the plan and the removal (the same take name written anew) is
    /// kept, and the report says why. The new save is made by hand in that gap. Seen failing with
    /// the check before the removal switched off: the new take was removed.
    #[test]
    fn a_file_saved_again_after_the_plan_is_kept() {
        let now = SystemTime::now();
        let root = dir("changed");
        let take = root.join("recordings/last.wav");
        file(&take, 1000, 30, now);
        file(&root.join("recordings/other.wav"), 1000, 20, now);
        let plan = plan(&areas(&root), &removing(0), now);
        assert_eq!(plan.picked.len(), 2);
        std::fs::write(&take, vec![1u8; 1200]).unwrap();
        let report = apply(plan, true);
        assert!(take.exists(), "the take saved after the plan is still there");
        assert_eq!(report.removed, [root.join("recordings/other.wav")]);
        assert!(report.kept.iter().any(|k| k.contains("last.wav") && k.contains("changed")), "{:?}", report.kept);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder that does not exist yet is empty, not an error; the names a backup must have.
    #[test]
    fn missing_folders_and_backup_names() {
        let root = dir("missing");
        let report = plan(&areas(&root.join("nothing-here")), &Policy::default(), SystemTime::now());
        assert_eq!((report.total_bytes, report.errors.len()), (0, 0));
        assert_eq!(slot_of(Path::new("C-07-1765000000000.syx")).as_deref(), Some("C-07"));
        assert_eq!(slot_of(Path::new("notes.syx")), None);
        assert_eq!(slot_of(Path::new("C-07-x.syx")), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
