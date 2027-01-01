//! One program slot write, from backup to proof.
//!
//! 1. Ask the synth for the slot (1Dh) and save its dump as a backup; with
//!    no backup nothing is written ([`crate::backup::WriteGate`]).
//! 2. Send the backup's image with the live patch applied (4Dh), the patch
//!    as it was when the write started, or as a policy running then would
//!    leave it.
//! 3. Wait up to [`STATUS_TIMEOUT`] for the synth's status reply (2xh).
//! 4. Read the slot back (1Dh) and compare it with what was sent, byte for
//!    byte. The write counts as done only when the two match.
//!
//! The caller polls: the GUI once a frame, the MCP tool every few ms.

use std::path::PathBuf;
use std::sync::{Arc, mpsc::TryRecvError};
use std::time::{Duration, Instant};

use ps3300_core::hardware::{CcTarget, HardwarePatch, ProgramSlot};

use crate::backup::{self, GateStep, WriteGate, save_backup};
use crate::engine::{Engine, ProgramWrite, SentAt, SlotWriteLock};
use crate::sysex::{DumpStatus, ProgramImage};

/// How long a write waits for the synth's status reply before reading back anyway.
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
/// How long it waits for the read-back dump.
pub const READ_BACK_TIMEOUT: Duration = backup::REPLY_TIMEOUT;
/// How long the worker may take to send the dump.
pub(crate) const SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// What reading the slot back after the write showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadBack {
    /// Not read: the write was refused or never sent.
    NotRead,
    /// Asked, but no dump of the slot came within [`READ_BACK_TIMEOUT`].
    NoReply,
    /// A dump came that does not hold one whole program image.
    Unreadable,
    /// The slot holds exactly the 640 bytes sent.
    Matches,
    /// The slot differs from what was sent at these offsets of the image.
    /// `same_as_backup` is true when it still holds its old program.
    Differs { offsets: Vec<usize>, same_as_backup: bool },
}

/// Keep the exact, verified preimage and the bytes we expect to find if the
/// player asks for a restore on this same connection. Never import a path.
#[derive(Debug)]
struct Recovery {
    before: ProgramImage,
    after: ProgramImage,
}

/// Recent writes for the instrument monitor. Stored only in the running engine.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WriteRecord {
    #[serde(skip)]
    recovery: Option<Arc<Recovery>>,
    pub slot: String,
    pub patch: String,
    pub route: u64,
    pub outcome: &'static str,
    pub backup: Option<PathBuf>,
    pub duration_ms: u128,
    pub message: String,
}

/// The outcome of one slot write.
#[derive(Debug, Clone)]
pub struct SlotWriteReport {
    recovery: Option<Arc<Recovery>>,
    pub uncertain: bool,
    pub route: u64,
    pub requested_patch: String,
    pub slot: ProgramSlot,
    /// The `.syx` file with the slot's contents before the write, once saved.
    pub backup: Option<PathBuf>,
    /// True once the dump left for the synth.
    pub sent: bool,
    /// The synth's status reply to the dump; `None` when none came in time.
    pub status: Option<DumpStatus>,
    pub read_back: ReadBack,
    /// Fields whose value differs from the backup.
    pub changed: Vec<(CcTarget, u8)>,
    /// Bytes of the image that differ from the backup.
    pub bytes_changed: usize,
    /// One line for the musician or the agent.
    pub message: String,
}

impl SlotWriteReport {
    pub fn outcome(&self) -> &'static str {
        if self.uncertain { "dispatch unknown" }
        else if self.verified() { "verified" }
        else if matches!(self.read_back, ReadBack::Differs { .. }) { "mismatch" }
        else if self.sent { "unverified" }
        else { "not sent" }
    }

    /// True only when the read-back matches the image sent.
    pub fn verified(&self) -> bool {
        self.read_back == ReadBack::Matches
    }
}

#[derive(Debug)]
pub enum SlotWriteStep {
    Waiting,
    Done(Box<SlotWriteReport>),
}

#[derive(Debug)]
enum Stage {
    Saving(std::sync::mpsc::Receiver<GateStep>, Instant),
    Asking(std::sync::mpsc::Receiver<crate::engine::SentAt>, Instant),
    Checking(ProgramWrite, Option<DumpStatus>, std::sync::mpsc::Receiver<crate::engine::SentAt>, Instant),
    Backup(WriteGate),
    Sending { write: ProgramWrite, since: Instant },
    Status { write: ProgramWrite, sent_at: Instant },
    ReadBack { write: ProgramWrite, status: Option<DumpStatus>, requested_at: Instant },
    Finished,
}

/// A slot write in progress. Only one runs per engine at a time.
#[derive(Debug)]
pub struct SlotWrite {
    began: Instant,
    route: u64,
    slot: ProgramSlot,
    backups_dir: Option<PathBuf>,
    /// The live patch when the write was confirmed, as it stands if the policy running then stops;
    /// this is what is written.
    patch: HardwarePatch,
    exact: Option<Box<ProgramImage>>,
    /// For a Restore, the bytes it sends and the backup file that holds the same program.
    restore: Option<(PathBuf, Arc<Recovery>)>,
    panic: u64,
    stage: Stage,
    _lock: SlotWriteLock,
}

impl SlotWrite {
    /// Take the live patch as it is now, the one the musician or agent
    /// confirmed, and ask the synth for the slot's current contents, the
    /// first step. While a policy runs that is the patch it would leave behind, not the levels it
    /// holds at that moment ([`Engine::patch_under_run`]). A trajectory or an edit while the
    /// backup comes back does not change what is written. Refused while another slot write runs,
    /// and after a program change until the synth's edit buffer has been read again: until then
    /// the live patch may still be the previous program's sound, which the write would store in
    /// `slot`.
    pub fn start(engine: &Engine, slot: ProgramSlot, backups_dir: Option<PathBuf>) -> Result<Self, String> {
        Self::start_on(engine, engine.route_generation(), slot, backups_dir)
    }

    pub fn start_on(engine: &Engine, route: u64, slot: ProgramSlot, backups_dir: Option<PathBuf>) -> Result<Self, String> {
        Self::begin(engine, route, slot, backups_dir, None)
    }

    fn last_backup(engine: &Engine, slot: ProgramSlot) -> Option<(PathBuf, Arc<Recovery>)> {
        let route = engine.route_generation();
        let label = slot.label();
        let record = engine.recent_writes().into_iter().find(|w| w.route == route && w.slot == label && w.outcome != "not sent")?;
        Some((record.backup?, record.recovery?))
    }

    /// Identifies the last verified write in this engine's recent history.
    pub fn restorable_backup(engine: &Engine, slot: ProgramSlot) -> Option<PathBuf> {
        Self::last_backup(engine, slot).map(|(path, _)| path)
    }

    /// The path identifies the specific write reviewed in the window. Only the
    /// verified bytes retained by this engine can be sent, never file input.
    pub fn restore_on(engine: &Engine, route: u64, slot: ProgramSlot, backups_dir: Option<PathBuf>, reviewed: PathBuf) -> Result<Self, String> {
        Self::begin(engine, route, slot, backups_dir, Some(reviewed))
    }

    fn begin(engine: &Engine, route: u64, slot: ProgramSlot, backups_dir: Option<PathBuf>, reviewed: Option<PathBuf>) -> Result<Self, String> {
        let panic = engine.panic_count();
        if route != engine.route_generation() {
            return Err("WRITE refused: connection changed. Confirm the destination again.".into());
        }
        // Checked before the live patch is read below. A program change landing between the two
        // does not move the live patch (only its edit buffer's reply does), so what is read is
        // still the sound confirmed before the change.
        if let Some(changed) = engine.program_change_pending() {
            let why = format!("WRITE refused, {} was not touched: {}", slot.label(), crate::engine::program_change_refusal(changed));
            tracing::warn!("{why}");
            return Err(why);
        }
        let lock = engine
            .try_lock_slot_write()
            .ok_or_else(|| format!("WRITE refused: another program write is still running, so {} was not touched", slot.label()))?;
        // Under a run the saver holds the levels, not the settings, and the slot can be played from
        // the synth's own panel, so what is stored goes through it here. With no run the live patch
        // has been through it.
        let (mut patch, saver) = engine.patch_and_run_saver();
        let restore = if let Some(reviewed) = reviewed {
            if saver.is_some() {
                return Err("Stop the performance before restoring a program.".into());
            }
            let (_, saved) = Self::last_backup(engine, slot).filter(|(path, _)| path == &reviewed)
                .ok_or("Restore expired. Review the last verified write on this connection.")?;
            patch = saved.before.patch();
            Some((reviewed, saved))
        } else {
            None
        };
        // During a run the worker follows temporary performance values. Never import
        // those into the approved, saver-limited settings.
        let exact = if saver.is_none() { engine.image_on_synth().map(Box::new) } else { None };
        let held = saver.map_or_else(Vec::new, |s| s.enforce(&mut patch));
        for held in held {
            tracing::info!("WRITE of {}: {held}", slot.label());
        }
        let reply = engine.slot_read(route, slot).map_err(|e|
            format!("WRITE refused, {} was not touched: its backup could not be asked for: {e}", slot.label()))?;
        tracing::info!(route, "WRITE {} requested backup", slot.label());
        Ok(Self { began: Instant::now(), route, slot, backups_dir, patch, exact, restore, panic, stage: Stage::Asking(reply, Instant::now()), _lock: lock })
    }

    pub fn slot(&self) -> ProgramSlot {
        self.slot
    }

    /// Still waiting for the backup: nothing has been sent to the slot yet.
    pub fn backing_up(&self) -> bool {
        matches!(self.stage, Stage::Backup(_) | Stage::Asking(..) | Stage::Saving(..))
    }

    /// Move on as far as the synth's replies allow.
    pub fn poll(&mut self, engine: &Engine, now: Instant) -> SlotWriteStep {
        if !self._lock.belongs_to(engine) {
            return SlotWriteStep::Done(Box::new(self.refused("WRITE refused: it was started on another connection. Check the original instrument.".into())));
        }
        loop {
            let stage = std::mem::replace(&mut self.stage, Stage::Finished);
            let before = std::mem::discriminant(&stage);
            let (next, done) = self.step(engine, stage, now);
            if let Some(report) = done {
                let status = report.status.map_or("none".to_string(), DumpStatus::technical);
                tracing::info!(route = self.route, outcome = report.outcome(), status, "WRITE {} finished: {}", self.slot.label(), report.message);
                engine.record_write(WriteRecord {
                    recovery: report.recovery.clone(),
                    route: self.route, slot: self.slot.label().to_string(), patch: report.requested_patch.clone(),
                    outcome: report.outcome(), backup: report.backup.clone(),
                    duration_ms: self.began.elapsed().as_millis(), message: report.message.clone(),
                });
                return SlotWriteStep::Done(Box::new(report));
            }
            let moved = std::mem::discriminant(&next) != before;
            self.stage = next;
            if !moved {
                return SlotWriteStep::Waiting;
            }
        }
    }

    fn step(&self, engine: &Engine, stage: Stage, now: Instant) -> (Stage, Option<SlotWriteReport>) {
        let label = self.slot.label();
        let changed = || self.route != engine.route_generation();
        let lost = "Connection changed. Check the original instrument before retrying.";
        match stage {
            Stage::Asking(rx, since) => match rx.try_recv() {
                Ok(Ok(at)) => (Stage::Backup(WriteGate::new(self.slot, at)), None),
                Err(TryRecvError::Empty) if now.saturating_duration_since(since) < SEND_TIMEOUT =>
                    (Stage::Asking(rx, since), None),
                other => (Stage::Finished, Some(self.refused(format!("WRITE refused, {label} was not touched: its backup could not be asked for: {}", not_asked(other))))),
            },
            Stage::Checking(write, status, rx, since) => match rx.try_recv() {
                Ok(Ok(requested_at)) => (Stage::ReadBack { write, status, requested_at }, None),
                Err(TryRecvError::Empty) if now.saturating_duration_since(since) < SEND_TIMEOUT =>
                    (Stage::Checking(write, status, rx, since), None),
                other => {
                    let mut report = self.finished(&write, status, ReadBack::NotRead);
                    report.message = format!(
                        "Sent {label}, but its read-back could not be asked for ({}), so the write is not verified. Check the original instrument. Old contents in {}",
                        not_asked(other),
                        write.backup.display()
                    );
                    (Stage::Finished, Some(report))
                }
            },
            Stage::Backup(gate) => {
                let mut replies = engine.received_programs_since(gate.requested_at());
                if changed() { return (Stage::Finished, Some(self.refused(format!("WRITE refused. {lost}")))); }
                replies.retain(|d| d.route == self.route);
                if replies.is_empty() {
                    return match gate.poll(&[], now, |_| unreachable!()) {
                        GateStep::Refuse(why) => (Stage::Finished, Some(self.refused(why))),
                        _ => (Stage::Backup(gate), None),
                    };
                }
                // The worker that syncs the file has no access to the MIDI engine.
                // Dropping this transaction while saving can never dispatch a write.
                let dir = self.backups_dir.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                let spawn = std::thread::Builder::new().name("slot-backup".into()).spawn(move || {
                    let step = gate.poll(&replies, now, |d| match &dir {
                        Some(dir) => save_backup(dir, d),
                        None => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no home directory to keep backups in")),
                    });
                    let _ = tx.send(step);
                });
                match spawn {
                    Ok(_) => (Stage::Saving(rx, now), None),
                    Err(e) => (Stage::Finished, Some(self.refused(format!("WRITE refused: backup task failed ({e})")))),
                }
            }
            Stage::Saving(rx, since) => match rx.try_recv() {
                Ok(GateStep::Write(receipt)) => {
                    tracing::info!(route = self.route, "WRITE {label} verified backup {}", receipt.path().display());
                    if changed() || receipt.route != self.route || receipt.slot() != self.slot {
                        return (Stage::Finished, Some(self.refused(format!("WRITE refused. {lost}"))));
                    }
                    if engine.panic_count() != self.panic {
                        return (Stage::Finished, Some(self.refused(format!("WRITE of {label} cancelled by PANIC"))));
                    }
                    let (image, changed) = if let Some((_, saved)) = &self.restore {
                        if receipt.image() != &saved.after {
                            return (Stage::Finished, Some(self.refused(format!("Restore refused. {label} changed since the verified write. Nothing was sent."))));
                        }
                        let mut fields: Vec<_> = saved.before.diff(&saved.after).into_iter().filter_map(crate::sysex::mapped_field_at).collect();
                        fields.dedup();
                        tracing::info!(route = self.route, "Restoring {label} from the previous verified backup");
                        (saved.before.clone(), fields)
                    } else {
                        let mut image = receipt.image().clone();
                        let mut settings = self.patch.clone();
                        settings.metadata.name.clear();
                        let fields = image.apply_with_precision(&settings, self.exact.as_deref());
                        (image, fields)
                    };
                    let write = engine.write_prepared_program(receipt, image, changed, self.panic);
                    (Stage::Sending { write, since: now }, None)
                }
                Ok(GateStep::Refuse(why)) => (Stage::Finished, Some(self.refused(why))),
                Err(TryRecvError::Empty) if now.saturating_duration_since(since) < Duration::from_secs(5) =>
                    (Stage::Saving(rx, since), None),
                _ => (Stage::Finished, Some(self.refused(format!("WRITE refused: the app could not confirm that the backup of {label} was saved, so nothing was written")))),
            },
            Stage::Sending { write, since } => match write.sent.try_recv() {
                Ok(Ok(sent_at)) => {
                    tracing::info!(route = self.route, "WRITE {label} sent, waiting for status");
                    (Stage::Status { write, sent_at }, None)
                }
                Ok(Err(why)) => {
                    let r = if write.dispatch.withdraw() {
                        self.not_sent(&write, format!("WRITE of {label} not sent ({why})"))
                    } else {
                        let mut r = self.not_sent(&write, format!("WRITE of {label} uncertain ({why}). Check before retrying."));
                        r.uncertain = true;
                        r
                    };
                    (Stage::Finished, Some(r))
                }
                Err(TryRecvError::Empty) if now.saturating_duration_since(since) < SEND_TIMEOUT => (Stage::Sending { write, since }, None),
                Err(_) => {
                    let withdrawn = write.dispatch.withdraw();
                    let mut r = self.not_sent(&write, if withdrawn {
                        format!("WRITE of {label} was called back before it was sent")
                    } else {
                        format!("WRITE of {label} may or may not have been sent. Check the original instrument before retrying")
                    });
                    r.uncertain = !withdrawn;
                    (Stage::Finished, Some(r))
                }
            },
            Stage::Status { write, sent_at } => {
                let status = engine.status_reply_since(sent_at).map(|(_, s)| s);
                if status.is_none() && now.saturating_duration_since(sent_at) < STATUS_TIMEOUT {
                    return (Stage::Status { write, sent_at }, None);
                }
                let rx = match engine.slot_read(self.route, self.slot) {
                    Ok(rx) => rx,
                    Err(e) => {
                    // The dump went out; only its proof is missing. Waiting out the read-back
                    // would end in "no read-back", which blames the synth for a request never sent.
                    let mut r = self.finished(&write, status, ReadBack::NotRead);
                    r.message = format!(
                        "Sent {label}, but its read-back could not be asked for ({e}), so the write is not verified. Old contents in {}",
                        write.backup.display()
                    );
                    tracing::warn!("{}", r.message);
                    return (Stage::Finished, Some(r));
                }};
                (Stage::Checking(write, status, rx, now), None)
            }
            Stage::ReadBack { write, status, requested_at } => {
                let reply = engine.received_programs_since(requested_at).into_iter().rev().find(|r| r.slot == self.slot && r.route == self.route);
                if changed() {
                    let mut report = self.finished(&write, status, ReadBack::NotRead);
                    report.message = format!("Sent {label}, unverified. {lost}");
                    return (Stage::Finished, Some(report));
                }
                let read_back = match reply {
                    Some(r) => match r.image {
                        Some(image) => {
                            let offsets = write.image.diff(&image);
                            if offsets.is_empty() {
                                ReadBack::Matches
                            } else {
                                ReadBack::Differs { offsets, same_as_backup: image == write.backup_image }
                            }
                        }
                        None => ReadBack::Unreadable,
                    },
                    None if now.saturating_duration_since(requested_at) < READ_BACK_TIMEOUT => {
                        return (Stage::ReadBack { write, status, requested_at }, None);
                    }
                    None => ReadBack::NoReply,
                };
                (Stage::Finished, Some(self.finished(&write, status, read_back)))
            }
            Stage::Finished => (Stage::Finished, None),
        }
    }

    fn refused(&self, why: String) -> SlotWriteReport {
        SlotWriteReport {
            recovery: None,
            uncertain: false,
            route: self.route,
            requested_patch: self.patch.metadata.name.clone(),
            slot: self.slot,
            backup: None,
            sent: false,
            status: None,
            read_back: ReadBack::NotRead,
            changed: Vec::new(),
            bytes_changed: 0,
            message: why,
        }
    }

    fn not_sent(&self, write: &ProgramWrite, message: String) -> SlotWriteReport {
        SlotWriteReport {
            recovery: None,
            uncertain: false,
            route: self.route,
            requested_patch: self.patch.metadata.name.clone(),
            slot: self.slot,
            backup: Some(write.backup.clone()),
            sent: false,
            status: None,
            read_back: ReadBack::NotRead,
            changed: write.changed.clone(),
            bytes_changed: write.image.diff(&write.backup_image).len(),
            message: format!("{message}; its backup is {}", write.backup.display()),
        }
    }

    fn finished(&self, write: &ProgramWrite, status: Option<DumpStatus>, read_back: ReadBack) -> SlotWriteReport {
        let label = self.slot.label();
        let said = match status {
            // The synth can say this and still keep its old program, so it is given as its word.
            Some(DumpStatus::LoadCompleted) => "the synth said it took the sound".to_string(),
            Some(DumpStatus::Busy) => "the synth was busy and did not take the sound".to_string(),
            Some(DumpStatus::ParameterError) => "the synth refused a value it was sent".to_string(),
            Some(DumpStatus::NoData) => "the synth said it had no data".to_string(),
            Some(DumpStatus::Timeout) => "the synth ran out of time and did not take the sound".to_string(),
            Some(DumpStatus::DataError) => "the synth reported an error in the data".to_string(),
            Some(DumpStatus::Unknown(_)) => "the synth gave an answer the app does not know".to_string(),
            None => format!("the synth did not say within {} s whether it took the sound", STATUS_TIMEOUT.as_secs()),
        };
        let fields = write.changed.len();
        let old = write.backup.display();
        let message = match &read_back {
            ReadBack::Matches => {
                let action = if self.restore.is_some() { "Restored" } else { "Wrote" };
                format!("{action} {label} ({fields} fields changed); {said}; the read-back matches all 640 bytes. Old contents in {old}")
            }
            ReadBack::Differs { offsets, same_as_backup } => {
                // Where the two differ is for the log; the player reads what happened and what to do.
                let shown: Vec<String> = offsets.iter().take(12).map(usize::to_string).collect();
                let more = if offsets.len() > 12 { ", ..." } else { "" };
                tracing::warn!("WRITE {label}: the read-back differs in {} bytes (offsets {}{more})", offsets.len(), shown.join(", "));
                if let Some((wanted, _)) = &self.restore {
                    // The window offers no second Restore after this one, and its Replace would store
                    // the live patch. The file is a whole dump for this slot, so sending it is enough.
                    let held = if *same_as_backup { " The slot still holds the program you wanted to replace." } else { "" };
                    format!(
                        "Restore of {label} did not land as sent: the slot reads back different from the program you wanted back; {said}.{held} Do not press WRITE again: it would store the live patch. The program you wanted back is in {}. Send that file to the synth with a SysEx program. What the slot held before this Restore is in {old}",
                        wanted.display()
                    )
                } else {
                    let held = if *same_as_backup { " The slot still holds its old program." } else { "" };
                    format!("WRITE of {label} did not land as sent: the slot reads back different from the sound you sent; {said}.{held} Try WRITE again. Old contents in {old}")
                }
            }
            ReadBack::NoReply => format!(
                "Sent {label}, but the synth sent no read-back within {} s, so the write is not verified; {said}. Old contents in {old}",
                READ_BACK_TIMEOUT.as_secs()
            ),
            ReadBack::Unreadable => {
                format!("Sent {label}, but its read-back is not one whole program image, so the write is not verified; {said}. Old contents in {old}")
            }
            ReadBack::NotRead => format!("WRITE of {label} was not read back. Old contents in {old}"),
        };
        SlotWriteReport {
            recovery: (read_back == ReadBack::Matches).then(|| Arc::new(Recovery { before: write.backup_image.clone(), after: write.image.clone() })),
            uncertain: false,
            route: self.route,
            requested_patch: self.patch.metadata.name.clone(),
            slot: self.slot,
            backup: Some(write.backup.clone()),
            sent: true,
            status,
            read_back,
            changed: write.changed.clone(),
            bytes_changed: write.image.diff(&write.backup_image).len(),
            message,
        }
    }
}

/// Why a slot could not be asked for, in words, from what the worker's channel gave back.
fn not_asked(answer: Result<SentAt, TryRecvError>) -> String {
    match answer {
        Ok(Err(why)) => why,
        Err(TryRecvError::Empty) => format!("the app did not send the request within {} s", SEND_TIMEOUT.as_secs()),
        Ok(Ok(_)) | Err(TryRecvError::Disconnected) => "the MIDI worker has stopped".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ps3300_core::cc::panel;

    use super::*;
    use crate::EngineConfig;
    use crate::fake_synth::{FakeSynth, filled_image};
    use crate::sysex::{self, ProgramImage};

    const SLOT: ProgramSlot = ProgramSlot { bank: 2, program: 6 };

    struct Rig {
        engine: Arc<Engine>,
        fake: FakeSynth,
        dir: PathBuf,
        original: ProgramImage,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.engine.shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A fake synth holding a full image in C-07, and a live patch that is
    /// that program with LEFT CUTOFF moved.
    fn rig(tag: &str) -> Rig {
        let fake = FakeSynth::new();
        let original = filled_image(11, "Strings 1");
        fake.set_program(SLOT, original.clone());
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let mut live = original.patch();
        let cutoff = live.get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        live.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, (cutoff + 40) % 128);
        engine.write(|s| s.live_patch = live);
        let dir = ps3300_core::test_dir::fresh(&format!("slot-write-{tag}"));
        Rig { engine, fake, dir, original }
    }

    fn run(r: &Rig) -> SlotWriteReport {
        complete(r, SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).expect("starts"))
    }

    fn complete(r: &Rig, mut w: SlotWrite) -> SlotWriteReport {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let SlotWriteStep::Done(report) = w.poll(&r.engine, Instant::now()) {
                return *report;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the write never finished");
    }

    #[test]
    fn a_restore_refuses_a_new_connection_an_unreviewed_path_and_an_intervening_edit() {
        let r = rig("restore-guards");
        let route = r.engine.route_generation();
        let backup = run(&r).backup.unwrap();
        assert_eq!(SlotWrite::restorable_backup(&r.engine, SLOT).as_ref(), Some(&backup));
        assert!(SlotWrite::restore_on(&r.engine, route, SLOT, Some(r.dir.clone()), r.dir.join("other.syx")).is_err());
        let changed = filled_image(9, "Player");
        r.fake.set_program(SLOT, changed.clone());
        let w = SlotWrite::restore_on(&r.engine, route, SLOT, Some(r.dir.clone()), backup.clone()).unwrap();
        let report = complete(&r, w);
        assert!(!report.sent && report.message.contains("changed since"), "{report:?}");
        assert_eq!(r.fake.program(SLOT), Some(changed));
        r.engine.retire_route();
        assert!(SlotWrite::restorable_backup(&r.engine, SLOT).is_none());
        assert!(SlotWrite::restore_on(&r.engine, route, SLOT, Some(r.dir.clone()), backup).is_err());
        assert_eq!(r.fake.program_writes().len(), 1);
    }

    #[test]
    fn panic_during_backup_blocks_the_pending_write() {
        let r = rig("panic");
        let w = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).unwrap();
        r.engine.stop_and_panic();
        let report = complete(&r, w);
        assert!(!report.sent && !report.uncertain, "{report:?}");
        assert!(r.fake.program_writes().is_empty());
    }

    #[test]
    fn instrument_change_after_durable_backup_refuses_commit() {
        let r = rig("after-durable");
        let mut write = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        // Drive one transition at a time, including the real persistence worker.
        loop {
            assert!(Instant::now() < until);
            let stage = std::mem::replace(&mut write.stage, Stage::Finished);
            if let Stage::Saving(rx, _) = stage {
                let GateStep::Write(receipt) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else { panic!() };
                assert!(receipt.path().exists());
                r.engine.retire_route();
                let pending = r.engine.write_program(receipt, &write.patch);
                assert!(pending.sent.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
                assert!(r.fake.program_writes().is_empty());
                assert!(r.engine.received_program(SLOT).is_none());
                break;
            }
            let (next, report) = write.step(&r.engine, stage, Instant::now());
            assert!(report.is_none());
            write.stage = next;
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_slot_keeps_the_confirmed_ten_bit_edit() {
        let r = rig("exact");
        let mut exact = r.original.clone();
        let target = CcTarget::Panel(0);
        assert!(exact.set_ten_bit(target, panel::DLPF_CUTOFF, 517));
        r.fake.set_edit_buffer(exact.clone());
        r.engine.request_current_dump();
        let deadline = Instant::now() + Duration::from_secs(3);
        while r.engine.image_on_synth().as_ref() != Some(&exact) {
            assert!(Instant::now() < deadline, "worker did not publish the edit");
            std::thread::sleep(Duration::from_millis(5));
        }
        r.engine.write(|s| s.live_patch = exact.patch());
        let report = run(&r);
        assert!(report.verified(), "{report:?}");
        assert_eq!(r.fake.program(SLOT).unwrap().ten_bit(target, panel::DLPF_CUTOFF), Some(517));
    }

    #[test]
    fn a_write_sends_the_slots_own_image_with_the_edit_and_reads_it_back() {
        let r = rig("ok");
        let report = run(&r);
        assert!(report.verified(), "{report:?}");
        assert_eq!(report.status, Some(DumpStatus::LoadCompleted));
        assert_eq!(report.changed, vec![(CcTarget::Panel(0), panel::DLPF_CUTOFF)]);
        assert!(report.message.contains("matches all 640 bytes"), "{}", report.message);

        let writes = r.fake.program_writes();
        assert_eq!(writes.len(), 1, "one 4Dh");
        let (slot, sent) = &writes[0];
        assert_eq!(*slot, SLOT);
        let moved = sent.diff(&r.original);
        assert!(!moved.is_empty() && moved.iter().all(|&o| o == 448 + 48 || o == 448 + 49), "only LEFT CUTOFF moves: {moved:?}");
        assert_eq!(sent.name(), "Strings 1");
        assert_eq!(sent.panel_texts(), r.original.panel_texts());
        assert_eq!(r.fake.program(SLOT).as_ref(), Some(sent), "the slot holds what was sent");

        let backup = report.backup.expect("saved");
        assert_eq!(std::fs::read(&backup).unwrap(), sysex::program_dump(0, SLOT, &r.original), "the backup is the slot before the write");
        // Request, write, read-back: 1Dh, 4Dh, 1Dh in that order.
        let functions: Vec<u8> = r.fake.received().iter().filter(|m| m.len() > 7 && m[1] == 0x42).map(|m| m[6]).collect();
        assert_eq!(functions, vec![0x1D, 0x4D, 0x1D]);
    }

    /// What is written is the patch when the write started. A change while
    /// the backup comes back (a trajectory tick, an edit) stays out of the slot.
    #[test]
    fn the_patch_written_is_the_one_confirmed_not_a_later_one() {
        let r = rig("later");
        let mut w = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).expect("starts");
        let confirmed = r.engine.live_patch();
        let reso = confirmed.get(CcTarget::Panel(2), panel::RESO_1);
        r.engine.write(|s| s.live_patch.set(CcTarget::Panel(2), panel::RESO_1, (reso + 30) % 128));
        let deadline = Instant::now() + Duration::from_secs(10);
        let report = loop {
            if let SlotWriteStep::Done(report) = w.poll(&r.engine, Instant::now()) {
                break *report;
            }
            assert!(Instant::now() < deadline, "the write never finished");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(report.verified(), "{report:?}");
        assert_eq!(report.changed, vec![(CcTarget::Panel(0), panel::DLPF_CUTOFF)], "only the confirmed edit");
        let (_, sent) = &r.fake.program_writes()[0];
        assert_eq!(sent.patch().get(CcTarget::Panel(2), panel::RESO_1), reso, "the later RESO change is not in the slot");
    }

    /// A write while a mode runs stores the mixer as it is set, not the levels the mode holds then.
    #[test]
    fn a_write_in_a_run_stores_the_settings() {
        use ps3300_core::cc::mixer::{CH_ON, CH_VOLUME};
        let r = rig("run");
        r.engine.write(|s| {
            s.set_ccs_live(&CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, 90)));
            s.set_ccs_live(&CH_ON.map(|cc| (CcTarget::Mixer, cc, 127)));
            for (p, hot) in [(0, 0), (1, 0), (2, 127)] {
                s.set_ccs_live(&[panel::DLPF_PEAK, panel::RESO_INT].map(|cc| (CcTarget::Panel(p), cc, hot)));
            }
        });
        let ticket = r.engine.arm_restore();
        r.engine.write_restorable(ticket, &CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, 0)), &[]).expect("the run goes on");
        // Over the speaker saver's 100: the slot can be played from the synth's own panel, with
        // nobody to hold it back.
        r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, CH_VOLUME[2], 127));
        let report = run(&r);
        assert!(report.verified(), "{report:?}");
        let (_, sent) = &r.fake.program_writes()[0];
        assert_eq!(CH_VOLUME.map(|cc| sent.patch().get(CcTarget::Mixer, cc)), [90, 90, 100]);
        assert_eq!(CH_VOLUME.map(|cc| r.engine.live_patch().get(CcTarget::Mixer, cc)), [0; 3], "the run plays on");
        r.engine.finish_restore(ticket);
    }

    #[test]
    fn a_stop_cannot_remove_the_saver_from_a_pending_snapshot() {
        use ps3300_core::cc::mixer::{CH_ON, CH_VOLUME};
        let r = rig("stop-snapshot");
        let ticket = r.engine.arm_restore();
        r.engine.write_restorable(ticket, &CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, 0)), &[]).unwrap();
        r.engine.write(|s| {
            s.set_cc_live(CcTarget::Mixer, CH_ON[2], 127);
            s.set_ccs_live(&[panel::DLPF_PEAK, panel::RESO_INT].map(|cc| (CcTarget::Panel(2), cc, 127)));
            s.set_cc_live(CcTarget::Mixer, CH_VOLUME[2], 127);
        });
        let (mut pending, saver) = r.engine.patch_and_run_saver();
        r.engine.finish_restore(ticket).unwrap();
        assert!(r.engine.patch_and_run_saver().1.is_none());
        assert_eq!(pending.get(CcTarget::Mixer, CH_VOLUME[2]), 127);
        assert!(!saver.unwrap().enforce(&mut pending).is_empty());
        assert!(pending.get(CcTarget::Mixer, CH_VOLUME[2]) <= 100);
    }

    /// The player reads what happened and what to do; the byte offsets go to the log.
    #[test]
    fn a_read_back_that_differs_is_reported() {
        let r = rig("differs");
        r.fake.keep_wrong_byte_once(500, r.original.as_bytes()[500] ^ 0x55);
        let (log, _guard) = crate::engine::WarnLines::capture();
        let report = run(&r);
        assert!(!report.verified());
        assert_eq!(report.read_back, ReadBack::Differs { offsets: vec![500], same_as_backup: false });
        let said = &report.message;
        assert!(said.contains("did not land as sent: the slot reads back different from the sound you sent") && said.contains("Try WRITE again."), "{said}");
        let before_the_path = said.split("Old contents in").next().unwrap();
        assert!(!before_the_path.contains("offset") && !before_the_path.contains("500"), "no byte offsets in what the player reads: {said}");
        let lines = log.lines();
        assert!(lines.iter().any(|l| l == "WRITE C-07: the read-back differs in 1 bytes (offsets 500)"), "the log says where: {lines:?}");
    }

    /// A Restore that did not land sends the player to the file of the program they wanted back.
    /// WRITE again would store the live patch, and the newest backup holds the program they wanted
    /// to be rid of.
    #[test]
    fn a_restore_that_did_not_land_names_the_file_of_the_program_wanted_back() {
        let r = rig("restore-differs");
        let route = r.engine.route_generation();
        let wanted = run(&r).backup.expect("saved");
        // The newer backup is named by the time its dump came, so the two never share a name.
        std::thread::sleep(Duration::from_millis(5));
        r.fake.keep_wrong_byte_once(500, r.original.as_bytes()[500] ^ 0x55);
        let w = SlotWrite::restore_on(&r.engine, route, SLOT, Some(r.dir.clone()), wanted.clone()).unwrap();
        let report = complete(&r, w);
        assert_eq!(report.read_back, ReadBack::Differs { offsets: vec![500], same_as_backup: false });
        let newer = report.backup.clone().expect("saved");
        assert_ne!(newer, wanted);
        assert!(SlotWrite::restorable_backup(&r.engine, SLOT).is_none(), "the window offers no second Restore");
        let said = &report.message;
        assert!(said.starts_with("Restore of C-07 did not land as sent"), "{said}");
        assert!(!said.contains("Try WRITE again"), "{said}");
        assert!(said.contains(&format!("The program you wanted back is in {}", wanted.display())), "{said}");
        assert!(said.contains(&format!("What the slot held before this Restore is in {}", newer.display())), "{said}");
        assert_eq!(std::fs::read(&wanted).unwrap(), sysex::program_dump(0, SLOT, &r.original), "that file holds the program wanted back");
    }

    /// The synth kept what the slot held, which for a Restore is not the program wanted back.
    #[test]
    fn a_restore_the_synth_refused_says_the_slot_was_not_put_back() {
        let r = rig("restore-nak");
        let route = r.engine.route_generation();
        let wanted = run(&r).backup.expect("saved");
        r.fake.set_store(false);
        r.fake.set_status_reply(Some(0x26));
        let report = complete(&r, SlotWrite::restore_on(&r.engine, route, SLOT, Some(r.dir.clone()), wanted).unwrap());
        assert!(matches!(report.read_back, ReadBack::Differs { same_as_backup: true, .. }), "{report:?}");
        let said = &report.message;
        assert!(said.contains("The slot still holds the program you wanted to replace.") && !said.contains("its old program"), "{said}");
    }

    #[test]
    fn a_refusal_that_keeps_the_old_program_is_caught() {
        let r = rig("nak");
        r.fake.set_store(false);
        r.fake.set_status_reply(Some(0x26));
        let report = run(&r);
        assert_eq!(report.status, Some(DumpStatus::ParameterError));
        let ReadBack::Differs { same_as_backup, .. } = report.read_back else { panic!("{report:?}") };
        assert!(same_as_backup);
        assert!(report.message.contains("still holds its old program") && report.message.contains("the synth refused a value it was sent"), "{}", report.message);
        assert!(!report.message.contains("ParameterError"), "no code name in what the player reads: {}", report.message);
    }

    #[test]
    fn a_request_that_never_left_is_explained_in_words() {
        assert_eq!(not_asked(Ok(Err("no synth connected".into()))), "no synth connected");
        assert_eq!(not_asked(Err(TryRecvError::Empty)), "the app did not send the request within 1 s");
        assert_eq!(not_asked(Err(TryRecvError::Disconnected)), "the MIDI worker has stopped");
        // The same words in the report itself, where the channel's own names used to show.
        let r = rig("not-asked");
        let mut w = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Err("no synth connected".to_string())).unwrap();
        w.stage = Stage::Asking(rx, Instant::now());
        let report = complete(&r, w);
        assert!(!report.sent, "{report:?}");
        assert_eq!(report.message, "WRITE refused, C-07 was not touched: its backup could not be asked for: no synth connected");
    }

    #[test]
    fn no_status_reply_still_reads_back() {
        let r = rig("silent");
        r.fake.set_status_reply(None);
        let started = Instant::now();
        let report = run(&r);
        assert!(started.elapsed() >= STATUS_TIMEOUT, "waited for the status first");
        assert_eq!(report.status, None);
        assert!(report.verified(), "{report:?}");
        assert!(report.message.contains("the synth did not say within 2 s whether it took the sound"), "{}", report.message);
    }

    #[test]
    fn no_backup_means_nothing_is_written() {
        let r = rig("nobackup");
        r.fake.set_answer_reads(false);
        let report = run(&r);
        assert!(!report.sent && report.backup.is_none());
        assert_eq!(report.read_back, ReadBack::NotRead);
        assert!(report.message.contains("nothing was written"), "{}", report.message);
        assert!(r.fake.program_writes().is_empty());
    }

    /// WRITE right after a program change stores the new program's sound, not the old one the
    /// live patch held: the write is refused until the new program's edit buffer has been read,
    /// and that read becomes the live patch. The fake synth does not load a program on a program
    /// change, so the test loads B's sound into its edit buffer as the synth would. Seen failing
    /// with the refusal in `start` switched off (the write started before the edit buffer came),
    /// and with the worker's program change only selecting the slot (the wait never ended, as
    /// no request of the worker's was answered).
    #[test]
    fn a_write_after_a_program_change_stores_the_new_programs_sound() {
        let r = rig("program-change");
        const B: ProgramSlot = ProgramSlot { bank: 1, program: 3 };
        let brass = (0..3).fold(filled_image(23, "Brass"), |i, p| i.with_attack_hold(p, false));
        r.fake.set_program(B, brass.clone());
        r.fake.set_edit_buffer(brass.clone());
        r.fake.set_answer_reads(false);
        r.engine.program_change(B).expect("the worker runs");
        let Err(refused) = SlotWrite::start(&r.engine, B, Some(r.dir.clone())) else { panic!("refused before the edit buffer arrives") };
        assert!(refused.contains("changed to program") && refused.contains("was not touched") && refused.contains("PULL"), "{refused}");

        r.fake.set_answer_reads(true);
        r.engine.request_current_dump();
        let deadline = Instant::now() + Duration::from_secs(2);
        while r.engine.program_change_pending().is_some() {
            assert!(Instant::now() < deadline, "the new program's edit buffer never arrived");
            std::thread::sleep(Duration::from_millis(5));
        }
        let live = r.engine.live_patch();
        assert_eq!(live.metadata.name, "Brass", "the new program's sound is the live patch");
        assert_eq!(live.metadata.program_slot, Some(B));

        let mut w = SlotWrite::start(&r.engine, B, Some(r.dir.clone())).expect("starts once the edit buffer is read");
        let deadline = Instant::now() + Duration::from_secs(10);
        let report = loop {
            if let SlotWriteStep::Done(report) = w.poll(&r.engine, Instant::now()) {
                break *report;
            }
            assert!(Instant::now() < deadline, "the write never finished");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(report.verified(), "{report:?}");
        assert!(report.changed.is_empty(), "slot B keeps its own sound: {:?}", report.changed);
        let (slot, sent) = r.fake.program_writes().pop().expect("one 4Dh");
        assert_eq!(slot, B);
        assert_eq!(sent.patch(), brass.patch(), "slot B holds Brass, not Strings 1 with the edit");
    }

    /// A stopped worker refuses the backup's request, so WRITE is refused at once, saying why,
    /// and nothing is written. Seen failing with `start` asking through the fire-and-forget
    /// `request_program_dump`: the write started and waited for a backup that was never asked for.
    #[test]
    fn a_write_on_a_stopped_worker_is_refused_at_once() {
        let r = rig("stopped");
        assert!(r.engine.shutdown(), "the worker ended");
        let Err(why) = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())) else { panic!("a write on a stopped worker started") };
        assert!(why.contains("WRITE refused") && why.contains("was not touched") && why.contains("the MIDI worker has stopped"), "{why}");
        assert!(r.fake.program_writes().is_empty());
    }

    /// The worker stops after the dump has gone out and before the read-back is asked for: the
    /// write says it was sent and is not verified because the read-back could not be asked for,
    /// at once, not after waiting out a read-back the synth was never asked for. Seen failing with
    /// the read-back asked through the fire-and-forget `request_program_dump`: the report said the
    /// synth sent no read-back.
    #[test]
    fn a_worker_stopped_before_the_read_back_is_named() {
        let r = rig("stopped-read-back");
        // No status reply, so the write waits in `Status` until the worker is stopped.
        r.fake.set_status_reply(None);
        let mut w = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).expect("starts");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(w.stage, Stage::Status { .. }) {
            assert!(matches!(w.poll(&r.engine, Instant::now()), SlotWriteStep::Waiting), "finished before the dump went out");
            assert!(Instant::now() < deadline, "the dump never went out");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(r.engine.shutdown(), "the worker ended");
        let report = loop {
            if let SlotWriteStep::Done(report) = w.poll(&r.engine, Instant::now()) {
                break *report;
            }
            assert!(Instant::now() < deadline + STATUS_TIMEOUT, "the write never finished");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(report.sent && !report.verified() && report.read_back == ReadBack::NotRead, "{report:?}");
        assert!(report.message.contains("read-back could not be asked for") && report.message.contains("the MIDI worker has stopped"), "{}", report.message);
    }

    #[test]
    fn one_slot_write_runs_at_a_time() {
        let r = rig("busy");
        let first = SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).unwrap();
        let err = SlotWrite::start(&r.engine, ProgramSlot::new(0, 0), Some(r.dir.clone())).unwrap_err();
        assert!(err.contains("another program write"), "{err}");
        drop(first);
        assert!(SlotWrite::start(&r.engine, SLOT, Some(r.dir.clone())).is_ok(), "free again once the first is dropped");
    }
}
