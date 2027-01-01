//! The backup gate in front of a program WRITE.
//!
//! Before a slot is overwritten its current contents are read back from the
//! synth (SysEx 1Dh, reply 4Dh) and saved as a `.syx` file. Only a saved
//! backup of the same slot yields a [`BackupReceipt`], and
//! [`crate::Engine::write_program`] takes nothing else, so there is no write
//! without a backup. The receipt also carries the backup's program image:
//! the write is that image with the live patch's changes applied, so the
//! slot's names, unmapped bytes and 10-bit low bits survive it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ps3300_core::hardware::{HardwarePatch, ProgramSlot};

use crate::sysex::ProgramImage;

/// How long the gate waits for the synth's dump of the slot.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// A program dump (4Dh) the synth sent.
#[derive(Debug, Clone)]
pub struct ReceivedProgram {
    pub(crate) route: u64,
    pub slot: ProgramSlot,
    /// The message as it arrived, F0 to F7.
    pub raw: Vec<u8>,
    pub patch: HardwarePatch,
    /// The unpacked program, every byte as sent; `None` when the dump does
    /// not hold exactly one program.
    pub image: Option<ProgramImage>,
    /// Arrival time, for matching a reply to the request that asked for it.
    pub received_at: Instant,
    /// Arrival wall clock, ms since the Unix epoch.
    pub received_ms: u64,
}

impl ReceivedProgram {
    /// Build from a 4Dh message as it arrived; `None` for any other message.
    pub fn from_message(raw: Vec<u8>, received_at: Instant, received_ms: u64) -> Option<Self> {
        let Some(crate::sysex::Ps3300Exclusive::Program(slot, patch)) = crate::sysex::parse_ps3300(&raw) else { return None };
        let image = crate::sysex::dump_image(&raw).map(|(_, i)| i);
        Some(Self { route: 0, slot, raw, patch, image, received_at, received_ms })
    }
}

/// Proof that a slot's previous contents are saved. Only [`WriteGate::poll`]
/// makes one, and [`crate::Engine::write_program`] uses it up, so one backup
/// allows one write. It cannot be copied or used twice:
///
/// ```
/// use ps3300_core::hardware::HardwarePatch;
/// fn write(engine: &ps3300_midi::Engine, receipt: ps3300_midi::BackupReceipt, patch: &HardwarePatch) {
///     engine.write_program(receipt, patch);
/// }
/// ```
///
/// ```compile_fail
/// use ps3300_core::hardware::HardwarePatch;
/// fn write_twice(engine: &ps3300_midi::Engine, receipt: ps3300_midi::BackupReceipt, patch: &HardwarePatch) {
///     engine.write_program(receipt, patch);
///     engine.write_program(receipt, patch);
/// }
/// ```
///
/// ```compile_fail
/// fn copy(receipt: &ps3300_midi::BackupReceipt) -> ps3300_midi::BackupReceipt {
///     receipt.clone()
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct BackupReceipt {
    pub(crate) route: u64,
    slot: ProgramSlot,
    path: PathBuf,
    image: Box<ProgramImage>,
}

impl BackupReceipt {
    pub fn slot(&self) -> ProgramSlot {
        self.slot
    }

    /// The `.syx` file holding the slot's contents before the write.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The slot's program as the backup holds it, every byte as the synth sent it.
    pub fn image(&self) -> &ProgramImage {
        &self.image
    }
}

/// Save a dump's raw bytes as `<dir>/<slot>-<unix_ms>.syx`, never replacing
/// an existing file. Returns the path written.
pub fn save_backup(dir: &Path, dump: &ReceivedProgram) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}-{}.syx", dump.slot.label(), dump.received_ms));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    f.write_all(&dump.raw)?;
    f.sync_all()?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(path)
}

/// The writer's return value alone cannot authorize a destructive send. Check the file
/// from a fresh handle, including the slot address and every uninterpreted program byte.
fn verified(path: &Path, dump: &ReceivedProgram, image: &ProgramImage) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() != dump.raw.len() as u64 {
        return Err(std::io::Error::other("backup is not a complete program file"));
    }
    let bytes = std::fs::read(path)?;
    if bytes != dump.raw || !matches!(crate::sysex::dump_image(&bytes), Some((Some(slot), saved)) if slot == dump.slot && &saved == image) {
        return Err(std::io::Error::other("backup differs from the received program"));
    }
    Ok(())
}

/// What the gate says on one poll.
#[derive(Debug, PartialEq, Eq)]
pub enum GateStep {
    /// No reply yet and still inside the timeout.
    Waiting,
    /// The backup is saved; the write may go out.
    Write(BackupReceipt),
    /// The write must not happen, and why.
    Refuse(String),
}

/// One WRITE waiting for its backup.
#[derive(Debug, Clone, Copy)]
pub struct WriteGate {
    slot: ProgramSlot,
    requested_at: Instant,
}

impl WriteGate {
    /// `requested_at` is taken just before the dump request goes out, so only
    /// replies that arrive after it count.
    pub fn new(slot: ProgramSlot, requested_at: Instant) -> Self {
        Self { slot, requested_at }
    }

    pub fn slot(&self) -> ProgramSlot {
        self.slot
    }

    pub fn requested_at(&self) -> Instant {
        self.requested_at
    }

    /// Decide from the dumps received so far. A reply for this slot is saved
    /// with `save`; a reply for another slot, a failed save or no reply within
    /// [`REPLY_TIMEOUT`] refuses the write.
    pub fn poll(
        &self,
        replies: &[ReceivedProgram],
        now: Instant,
        save: impl FnOnce(&ReceivedProgram) -> std::io::Result<PathBuf>,
    ) -> GateStep {
        let label = self.slot.label();
        let fresh: Vec<&ReceivedProgram> = replies.iter().filter(|r| r.received_at >= self.requested_at).collect();
        if let Some(r) = fresh.iter().rev().find(|r| r.slot == self.slot) {
            let Some(image) = r.image.clone() else {
                return GateStep::Refuse(format!(
                    "WRITE refused: the synth's dump of {label} is not one whole program image, so it cannot be the base of the write; nothing was written"
                ));
            };
            return match save(r).and_then(|path| verified(&path, r, &image).map(|()| path)) {
                Ok(path) => GateStep::Write(BackupReceipt { route: r.route, slot: self.slot, path, image: Box::new(image) }),
                Err(e) => GateStep::Refuse(format!("WRITE refused: the backup of {label} could not be saved ({e}); nothing was written")),
            };
        }
        if let Some(r) = fresh.last() {
            return GateStep::Refuse(format!(
                "WRITE refused: the synth sent program {} when asked for {label}, so there is no backup; nothing was written",
                r.slot.label()
            ));
        }
        if now.saturating_duration_since(self.requested_at) >= REPLY_TIMEOUT {
            return GateStep::Refuse(format!(
                "WRITE refused: the synth sent no dump of {label} within {} s, so there is no backup; nothing was written. \
                 Check that the synth is on and its KBD/KNOB port reaches the workstation",
                REPLY_TIMEOUT.as_secs()
            ));
        }
        GateStep::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(slot: ProgramSlot, at: Instant) -> ReceivedProgram {
        let raw = crate::sysex::program_dump(0, slot, &crate::fake_synth::filled_image(3, "Old"));
        ReceivedProgram::from_message(raw, at, 1_700_000_000_123).unwrap()
    }

    fn tmp(tag: &str) -> PathBuf {
        ps3300_core::test_dir::fresh(&format!("backup-{tag}"))
    }

    #[test]
    fn a_reply_for_the_slot_is_saved_and_yields_a_receipt() {
        let slot = ProgramSlot::new(2, 6);
        let t0 = Instant::now();
        let gate = WriteGate::new(slot, t0);
        let dir = tmp("ok");
        let reply = dump(slot, t0 + Duration::from_millis(80));
        let step = gate.poll(std::slice::from_ref(&reply), t0 + Duration::from_millis(100), |d| save_backup(&dir, d));
        let GateStep::Write(receipt) = step else { panic!("expected a write, got {step:?}") };
        assert_eq!(receipt.slot(), slot);
        assert_eq!(receipt.path(), dir.join("C-07-1700000000123.syx"));
        assert_eq!(std::fs::read(receipt.path()).unwrap(), reply.raw, "the raw reply bytes, F0 to F7");
        assert_eq!(receipt.image(), &crate::fake_synth::filled_image(3, "Old"), "the receipt carries the slot's own image");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_successful_save_of_other_bytes_never_issues_a_receipt() {
        let slot = ProgramSlot::new(1, 2);
        let now = Instant::now();
        let dir = tmp("substituted");
        let step = WriteGate::new(slot, now).poll(&[dump(slot, now)], now, |reply| {
            let path = save_backup(&dir, reply)?;
            let other = crate::sysex::program_dump(0, slot, &crate::fake_synth::filled_image(4, "Other"));
            std::fs::write(&path, other)?;
            Ok(path)
        });
        assert!(matches!(step, GateStep::Refuse(ref why) if why.contains("backup")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dump_without_a_whole_image_refuses() {
        let slot = ProgramSlot::new(0, 2);
        let t0 = Instant::now();
        let mut reply = dump(slot, t0 + Duration::from_millis(20));
        reply.image = None;
        let never = |_: &ReceivedProgram| -> std::io::Result<PathBuf> { panic!("nothing to save") };
        let GateStep::Refuse(why) = WriteGate::new(slot, t0).poll(&[reply], t0 + Duration::from_millis(30), never) else {
            panic!("expected a refusal")
        };
        assert!(why.contains("not one whole program image") && why.contains("nothing was written"), "{why}");
    }

    #[test]
    fn no_reply_waits_then_refuses_after_the_timeout() {
        let slot = ProgramSlot::new(0, 0);
        let before = Instant::now();
        let t0 = before + Duration::from_millis(10);
        let gate = WriteGate::new(slot, t0);
        let never = |_: &ReceivedProgram| -> std::io::Result<PathBuf> { panic!("nothing to save") };
        assert_eq!(gate.poll(&[], t0 + Duration::from_millis(1999), never), GateStep::Waiting);
        // A reply from before the request is an old one, not the answer.
        let stale = dump(slot, before);
        assert_eq!(gate.poll(std::slice::from_ref(&stale), t0 + Duration::from_millis(10), never), GateStep::Waiting);
        let GateStep::Refuse(why) = gate.poll(&[stale], t0 + REPLY_TIMEOUT, never) else { panic!("expected a refusal") };
        assert!(why.contains("no dump of A-01") && why.contains("nothing was written"), "{why}");
    }

    #[test]
    fn a_reply_for_another_slot_refuses() {
        let t0 = Instant::now();
        let gate = WriteGate::new(ProgramSlot::new(1, 0), t0);
        let other = dump(ProgramSlot::new(1, 1), t0 + Duration::from_millis(50));
        let never = |_: &ReceivedProgram| -> std::io::Result<PathBuf> { panic!("the wrong slot is not saved") };
        let GateStep::Refuse(why) = gate.poll(&[other], t0 + Duration::from_millis(60), never) else { panic!("expected a refusal") };
        assert!(why.contains("sent program B-02 when asked for B-01"), "{why}");
    }

    #[test]
    fn a_failed_save_refuses() {
        let slot = ProgramSlot::new(3, 3);
        let t0 = Instant::now();
        let gate = WriteGate::new(slot, t0);
        let reply = dump(slot, t0 + Duration::from_millis(30));
        // A file where the directory should be makes create_dir_all fail.
        let blocker = tmp("blocked");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let GateStep::Refuse(why) = gate.poll(&[reply], t0 + Duration::from_millis(40), |d| save_backup(&blocker, d)) else {
            panic!("expected a refusal")
        };
        assert!(why.contains("could not be saved") && why.contains("nothing was written"), "{why}");
        let _ = std::fs::remove_file(&blocker);
    }

    #[test]
    fn a_backup_never_replaces_an_existing_file() {
        let dir = tmp("exists");
        let d = dump(ProgramSlot::new(0, 1), Instant::now());
        save_backup(&dir, &d).unwrap();
        assert!(save_backup(&dir, &d).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
