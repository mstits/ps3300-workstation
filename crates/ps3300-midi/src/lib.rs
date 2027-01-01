//! USB-MIDI I/O for the Korg PS-3300 FS: hot-plug port management, the
//! 100 Hz worker that mirrors the live patch and runs trajectories and MIDI
//! file playback, output
//! rate limiting with echo suppression, and SysEx framing. `timeline` works
//! out what a trajectory or a sequence sends, tick by tick, without a port.

pub mod authority;
pub mod backup;
pub mod control;
pub mod controllers;
pub mod engine;
#[cfg(any(test, feature = "test-support"))]
pub mod fake_synth;
pub mod fine_stream;
pub mod layout;
pub mod messages;
pub mod mode_probe;
pub mod operation;
pub mod ports;
pub mod run_ticks;
pub mod runner;
pub mod scheduler;
pub mod send_log;
pub mod sequencer;
pub mod slot_write;
pub mod sysex;
pub mod timeline;

pub use backup::{BackupReceipt, GateStep, ReceivedProgram, WriteGate};
pub use control::{Claim, Claimant, LeaseStatus, Refusal, WindowAct, WindowTakeover, Work};
#[cfg(any(test, feature = "test-support"))]
pub use fake_synth::{DemoEvent, FakeSynth};
pub use fine_stream::{FinePlan, Resolution};
pub use run_ticks::{RunRecorder, RunTicks, RunView, RunWatch};
pub use slot_write::{ReadBack, SlotWrite, SlotWriteReport, SlotWriteStep};
pub use sysex::ProgramImage;
pub use layout::WireLayout;
pub use engine::{
    AuditionStatus, Capabilities, ConnectionStatus, ControlStatus, EchoStatus, Engine, EngineConfig, EngineStatus, KeyboardNote, KeyboardNotesSeen, KeysForgotten, PolicyStatus, ProgramWrite, ReceivedEditBuffer,
    ReplayStatus, RestoreTicket, SentAt, SequenceInfo, ServoStatus, SlotWriteLock, TrajectoryInfo, TrajectoryProgress,
};
