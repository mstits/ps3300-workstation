//! A single-producer ring of `f32` samples built from atomics only.
//!
//! The audio callback is the one producer. It stores each sample into a slot
//! allocated up front and then publishes the new total, so a push never
//! allocates and never takes a lock. Any number of readers copy ranges out by
//! absolute sample index (the count of samples written before it). The ring
//! keeps the newest `capacity` samples. A read that asks for older samples,
//! or whose samples the producer overwrote while it was copying them, is
//! refused with [`Lost`], so a reader never gets a mix of old and new audio.
//!
//! How a reader sees an overwrite: the producer raises `claimed` before it
//! touches any slot, with a release fence between. A reader copies, then
//! loads `claimed` after an acquire fence. If the copy saw any value from the
//! new write, the fences order that write's `claimed` before the load, so the
//! reader sees the higher `claimed` and knows which indexes are gone.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

/// Most times a read of the newest samples is tried when the producer overwrites
/// it mid-copy.
pub(crate) const TRIES: usize = 16;

pub struct Ring {
    slots: Box<[AtomicU32]>,
    /// Samples published. Every index below this has been written.
    written: AtomicU64,
    /// Samples the producer may be writing. Raised before slots are touched.
    claimed: AtomicU64,
}

/// A read reached below the oldest sample the ring still holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lost {
    /// The oldest index still held when the read was refused.
    pub oldest: u64,
}

/// The one writer of a ring. Not `Clone`, so the ring has one producer.
pub struct Producer {
    ring: Arc<Ring>,
    next: u64,
}

/// A ring that holds `capacity` samples, and its only producer.
pub fn ring(capacity: usize) -> (Arc<Ring>, Producer) {
    let capacity = capacity.max(1);
    let slots: Box<[AtomicU32]> = (0..capacity).map(|_| AtomicU32::new(0)).collect();
    let ring = Arc::new(Ring { slots, written: AtomicU64::new(0), claimed: AtomicU64::new(0) });
    (ring.clone(), Producer { ring, next: 0 })
}

impl Producer {
    /// Append samples. Lock-free and allocation-free: safe on the audio thread.
    pub fn push<I: ExactSizeIterator<Item = f32>>(&mut self, samples: I) {
        let n = samples.len() as u64;
        if n == 0 {
            return;
        }
        let r = &*self.ring;
        let cap = r.slots.len() as u64;
        let start = self.next;
        r.claimed.store(start + n, Ordering::Relaxed);
        fence(Ordering::Release);
        let mut i = start;
        for x in samples.take(n as usize) {
            r.slots[(i % cap) as usize].store(x.to_bits(), Ordering::Relaxed);
            i += 1;
        }
        r.written.store(i, Ordering::Release);
        self.next = i;
    }

    pub fn ring(&self) -> &Arc<Ring> {
        &self.ring
    }
}

impl Ring {
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Samples written so far.
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    /// The oldest index a read can still ask for.
    pub fn oldest(&self) -> u64 {
        self.claimed.load(Ordering::Relaxed).saturating_sub(self.slots.len() as u64)
    }

    /// Append samples `from..to` to `out`. `to` is clamped to what has been
    /// written. On `Err`, `out` is left as it was.
    pub fn read_into(&self, from: u64, to: u64, out: &mut Vec<f32>) -> Result<(), Lost> {
        let cap = self.slots.len() as u64;
        let w = self.written();
        let to = to.min(w);
        if from >= to {
            return Ok(());
        }
        let start = out.len();
        out.extend((from..to).map(|i| f32::from_bits(self.slots[(i % cap) as usize].load(Ordering::Relaxed))));
        self.validate_read(from).inspect_err(|_| out.truncate(start))
    }

    /// Both copy and peak readers must validate *after* loading every slot.
    fn validate_read(&self, from: u64) -> Result<(), Lost> {
        fence(Ordering::Acquire);
        let oldest = self.oldest();
        if from < oldest { Err(Lost { oldest }) } else { Ok(()) }
    }

    /// Same window and retry limit as latest(), without allocating and copying
    /// up to a full ring of samples on each meter or guard read.
    pub(crate) fn latest_peak(&self, n: usize) -> Option<f32> {
        self.peak_before_validation(n, || {})
    }

    fn peak_before_validation(&self, n: usize, mut before_validate: impl FnMut()) -> Option<f32> {
        let cap = self.slots.len();
        let mut oldest = 0;
        for _ in 0..TRIES {
            let end = self.written();
            let from = end.saturating_sub(n.min(cap) as u64).max(oldest);
            if from >= end {
                return None;
            }
            // Split at the wrap so the inner loop has no per-sample division.
            let start = (from % cap as u64) as usize;
            let len = (end - from) as usize;
            let first = len.min(cap - start);
            // Nonnegative IEEE-754 encodings sort by magnitude. Both
            // infinities and every NaN exceed every finite magnitude. Keep
            // those faults visible even if adjacent samples are quiet.
            let mut peak = 0u32;
            for slice in [&self.slots[start..start + first], &self.slots[..len - first]] {
                for sample in slice {
                    peak = peak.max(sample.load(Ordering::Relaxed) & 0x7fff_ffff);
                }
            }
            before_validate();
            match self.validate_read(from) {
                Ok(()) => return Some(f32::from_bits(peak)),
                Err(lost) => oldest = lost.oldest,
            }
        }
        None
    }

    /// The newest `n` samples (fewer when fewer were written or `n` exceeds the
    /// capacity). Each time the producer overwrites the range mid-copy the
    /// read starts again at the newest sample as it is then, from the oldest
    /// one still held at the earliest. Empty when nothing was written, or when
    /// every one of [`TRIES`] copies was overwritten.
    pub fn latest(&self, n: usize) -> Vec<f32> {
        self.latest_after(n, || {})
    }

    /// `latest`, with `before_copy` run after each look at what is written and
    /// before the copy, where a reader can be held up while the producer goes on.
    fn latest_after(&self, n: usize, mut before_copy: impl FnMut()) -> Vec<f32> {
        let mut out = Vec::with_capacity(n.min(self.slots.len()));
        let mut oldest = 0;
        for _ in 0..TRIES {
            let w = self.written();
            let from = w.saturating_sub((n as u64).min(self.slots.len() as u64)).max(oldest);
            before_copy();
            match self.read_into(from, w, &mut out) {
                Ok(()) => return out,
                Err(e) => oldest = e.oldest,
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Sample `i` of the test pattern: exact in f32 for any index below 2^24.
    fn pattern(i: u64) -> f32 {
        (i % (1 << 24)) as f32
    }

    #[test]
    fn peak_matches_the_copied_window_through_wrap_and_partial_blocks() {
        for cap in [1, 2, 7, 32, 51] {
            let (r, mut p) = ring(cap);
            assert_eq!(r.latest_peak(100), None);
            for i in 0..150 {
                let x = [0., -0.9, 0.2, -0.0, 0.7, -0.3, 0.04][i % 7];
                p.push(std::iter::once(x));
                for n in [0, 1, 2, 5, cap, cap + 1, usize::MAX] {
                    let samples = r.latest(n);
                    let expected = (!samples.is_empty()).then(|| samples.iter().fold(0.0f32, |m, v| m.max(v.abs())));
                    assert_eq!(r.latest_peak(n), expected, "capacity {cap} index {i} count {n}");
                }
            }
        }
    }

    #[test]
    fn overwritten_peak_retries_and_never_reports_a_false_quiet_window() {
        let (r, mut p) = ring(8);
        p.push([0.; 8].into_iter());
        let mut calls = 0;
        let peak = r.peak_before_validation(4, || {
            calls += 1;
            if calls == 1 {
                p.push([-0.75; 8].into_iter());
            }
        });
        assert_eq!((peak, calls), (Some(0.75), 2));
        calls = 0;
        let peak = r.peak_before_validation(4, || {
            calls += 1;
            p.push([0.; 8].into_iter());
        });
        assert_eq!((peak, calls), (None, TRIES));
    }

    #[test]
    fn reads_return_what_was_written_by_index() {
        let (r, mut p) = ring(8);
        p.push((0..5u32).map(|i| pattern(u64::from(i))));
        let mut out = Vec::new();
        r.read_into(1, 4, &mut out).unwrap();
        assert_eq!(out, [1.0, 2.0, 3.0]);
        out.clear();
        r.read_into(3, 100, &mut out).unwrap();
        assert_eq!(out, [3.0, 4.0], "the end is clamped to what was written");
        assert_eq!(r.written(), 5);
        assert_eq!(r.latest(3), [2.0, 3.0, 4.0]);
        assert_eq!(r.latest(50), [0.0, 1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn samples_older_than_the_capacity_are_refused() {
        let (r, mut p) = ring(8);
        p.push((0..20u32).map(|i| pattern(u64::from(i))));
        let mut out = vec![-1.0];
        assert_eq!(r.read_into(11, 20, &mut out), Err(Lost { oldest: 12 }));
        assert_eq!(out, [-1.0], "a refused read leaves the buffer as it was");
        r.read_into(12, 20, &mut out).unwrap();
        assert_eq!(&out[1..], (12..20u64).map(pattern).collect::<Vec<_>>());
        assert_eq!(r.latest(100).len(), 8);
    }

    /// A reader held up for a whole lap between looking at what is written and
    /// copying it reads the newest samples as they are then, not nothing. Seen
    /// failing with the retry keeping the end it first saw: an empty read.
    #[test]
    fn a_reader_lapped_before_its_copy_reads_the_newest_samples_as_they_are_then() {
        let (r, mut p) = ring(8);
        p.push((0..8u32).map(|i| pattern(u64::from(i))));
        let mut held_up = false;
        let got = r.latest_after(3, || {
            if !std::mem::replace(&mut held_up, true) {
                p.push((8..20u32).map(|i| pattern(u64::from(i))));
            }
        });
        assert_eq!(got, [17.0, 18.0, 19.0]);
        let mut next = 20u32;
        let got = r.latest_after(3, || {
            p.push((next..next + 12).map(|i| pattern(u64::from(i))));
            next += 12;
        });
        assert!(got.is_empty() && next == 20 + 12 * TRIES as u32, "a reader lapped at every try gives up with nothing: {got:?}");
    }

    /// A reader copying the oldest edge while the producer laps the ring must
    /// never accept a copy holding a sample from a later lap. Switching off the
    /// check after the copy makes this fail within a few thousand reads.
    #[test]
    fn a_read_overwritten_while_it_copies_is_refused_not_torn() {
        let (r, mut p) = ring(256);
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut i = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    p.push((0..32u32).map(|k| pattern(i + u64::from(k))));
                    i += 32;
                }
            })
        };
        let (mut ok, mut lost) = (0u32, 0u32);
        let mut out = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while (ok < 20_000 || lost < 100) && std::time::Instant::now() < deadline {
            let w = r.written();
            let from = w.saturating_sub(250);
            out.clear();
            match r.read_into(from, w, &mut out) {
                Ok(()) => {
                    ok += 1;
                    for (k, v) in out.iter().enumerate() {
                        assert_eq!(*v, pattern(from + k as u64), "torn read at index {}", from + k as u64);
                    }
                }
                Err(e) => {
                    lost += 1;
                    assert!(e.oldest > from);
                }
            }
        }
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert!(ok > 0, "some reads succeed");
    }
}
