//! A movement of the player's own: From a WAV… in the Movement row takes how a recorded hum moves.
//!
//! The system's dialog stands beside the window, and a thread reads the file that was chosen
//! ([`played_sound::movement_of`]). The page keeps what comes back, so a reading that nobody waits for
//! leaves no file.
//!
//! It ends when the dialog is cancelled, when another movement is pressed meanwhile, when Find a Sound opens
//! a sound here, which comes with no movement on it, when the file has no movement to give and when the app
//! closes. The log has a line for the second, the third and the fourth. A page that is not drawn, for Stage or for another page, takes
//! up where it was once it is drawn again. PANIC, Stop and an assistant that plays change nothing in it, as
//! it asks the synth for nothing.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use ps3300_mcp::played_sound::{self, NoMovement};

use super::*;

/// What such a movement is called. The next one has a number behind it.
const NAME: &str = "My movement";

/// How far a movement from a recording is.
#[derive(Default)]
pub(in crate::app) enum Own {
    #[default]
    Rests,
    /// The dialog is open.
    Chooses(Receiver<PathBuf>),
    /// The file at this path is read.
    Reads(PathBuf, Receiver<Result<Expression, NoMovement>>),
}

/// The same, as the page draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum FromWav {
    /// This system has no dialog to choose a file in, so there is no button.
    NoDialog,
    Rests,
    Chooses,
    Reads,
}

/// Why there is no movement, for the player. More of it is in the log.
fn in_words(no: &NoMovement) -> String {
    match no {
        NoMovement::Unread(_) => pick_file::unread(),
        NoMovement::TooLong => "This recording is a minute long or longer. Choose a shorter one.".into(),
        NoMovement::Still(_) => "The app hears nothing in this recording that moves. Choose one with a hum in it.".into(),
    }
}

impl Own {
    pub(super) fn stands(&self) -> FromWav {
        match self {
            Self::Rests if !pick_file::HAS_DIALOG => FromWav::NoDialog,
            Self::Rests => FromWav::Rests,
            Self::Chooses(_) => FromWav::Chooses,
            Self::Reads(..) => FromWav::Reads,
        }
    }

    /// Open the dialog.
    pub(super) fn ask(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let chosen = pick_file::wav(ctx, "Choose a recording of a hum, or of another sound that moves");
        *self = Self::Chooses(chosen.ok_or("The app could not open the dialog to choose a file in.")?);
        Ok(())
    }

    /// End it before there is a movement, for what `meanwhile` says.
    pub(in crate::app) fn give_up(&mut self, meanwhile: &str) {
        if !matches!(std::mem::take(self), Self::Rests) {
            tracing::info!("the movement from a WAV was given up: {meanwhile}");
        }
    }

    /// Go on as soon as there is a file or a movement. Gives the movement and the file it came from, or why
    /// there is none.
    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Option<Result<(Expression, PathBuf), String>> {
        match self {
            Self::Rests => None,
            Self::Chooses(chosen) => {
                match chosen.try_recv() {
                    Ok(path) => *self = Self::Reads(path.clone(), read(ctx, path)),
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => *self = Self::Rests,
                }
                None
            }
            Self::Reads(path, answer) => {
                let read = match answer.try_recv() {
                    Ok(read) => read,
                    Err(TryRecvError::Empty) => return None,
                    Err(TryRecvError::Disconnected) => Err(NoMovement::Unread("the app stopped reading it".into())),
                };
                let path = std::mem::take(path);
                *self = Self::Rests;
                Some(read.map(|e| (e, path)).map_err(|no| {
                    tracing::warn!("no movement was taken from a WAV: {no:?}");
                    in_words(&no)
                }))
            }
        }
    }
}

/// Read how the file at `path` moves on a thread of its own.
fn read(ctx: &egui::Context, path: PathBuf) -> Receiver<Result<Expression, NoMovement>> {
    let (tell, answer) = mpsc::channel();
    let ctx = ctx.clone();
    let reads = std::thread::Builder::new().name("own-movement".into()).spawn(move || {
        let _ = tell.send(played_sound::movement_of(&path, NAME));
        ctx.request_repaint();
    });
    if let Err(why) = reads {
        tracing::warn!("there is no thread to read a WAV on: {why}");
    }
    answer
}
