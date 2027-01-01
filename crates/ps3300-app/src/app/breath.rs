//! Make it breathe: the app's own breath put under a strike that is kept, by the function behind
//! voice_to_gesture's `texture` (`played_sound::weave_kept`). The strike's file is all it takes, so each page
//! that shows a kept strike has the button: Find a Sound under the answer to a recording, and Play from the
//! keys, where the strike still is once that answer is gone.
//!
//! It is worked out on a thread of its own ([`AtWork`]), which belongs to the page that began it. What ends
//! it there is in that page's module doc.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use eframe::egui;
use ps3300_core::phrase::{PhraseFile, Store};
use ps3300_core::play_sound::Kind;
use ps3300_core::weave::BREATH;
use ps3300_mcp::played_sound::{self, Halt, Refused};

/// The button on either page, and what it says of itself.
pub(super) const BUTTON: &str = "Make it breathe";
pub(super) const TIP: &str = "Its strike, then a breath for as long as you hold the key";

/// Work on a thread of its own that comes to a `T`. Dropping it ends it. However it is ended before it
/// came to anything, the log has one line on it.
pub(super) struct AtWork<T> {
    /// What it is, for the log.
    what: String,
    halt: Arc<Halt>,
    /// It was ended, or what it came to was taken up.
    over: Cell<bool>,
    result: Receiver<Result<T, Refused>>,
}

impl<T> Drop for AtWork<T> {
    fn drop(&mut self) {
        self.end();
    }
}

impl<T> AtWork<T> {
    /// End it, so that it keeps nothing. False where it is over already, or had kept all it makes before
    /// this came.
    pub(super) fn end(&self) -> bool {
        let ended = !self.over.get() && self.halt.now();
        if ended {
            self.over.set(true);
            tracing::info!("{} was ended before it was kept", self.what);
        }
        ended
    }
}

impl<T: Send + 'static> AtWork<T> {
    pub(super) fn begin(ctx: &egui::Context, what: String, work: impl FnOnce(&Halt) -> Result<T, Refused> + Send + 'static) -> Result<Self, Refused> {
        let halt = Arc::new(Halt::default());
        let (tx, result) = mpsc::channel();
        let (ends, ctx) = (halt.clone(), ctx.clone());
        let thread = std::thread::Builder::new().name("play-this-sound".into()).spawn(move || {
            let _ = tx.send(work(&ends));
            ctx.request_repaint();
        });
        thread.map(|_| Self { what, halt, over: Cell::new(false), result }).map_err(|e| Refused::Other(format!("the app could not start working on it: {e}")))
    }

    /// What it came to, once it has.
    pub(super) fn came_to(&self) -> Option<Result<T, Refused>> {
        let came = match self.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err(Refused::Other("the app stopped working on it. Try again".into())),
            Ok(result) => result,
        };
        self.over.set(true);
        Some(came)
    }
}

/// A strike with the breath under it, as it is kept.
pub(super) struct Woven {
    pub(super) name: String,
    /// What the player hears.
    pub(super) says: String,
    /// Somebody else had made it before the press.
    pub(super) made_before: bool,
}

impl Woven {
    fn new(name: String, file: &PhraseFile, made_before: bool) -> Self {
        Self { name, says: file.says.clone(), made_before }
    }
}

/// Put the breath under the strike that is kept as `struck`, as it is kept. One that is there already is
/// taken up as it is.
pub(super) fn weave(store: &Store, struck: &str, halt: &Halt) -> Result<Woven, Refused> {
    let name = struck.strip_suffix(Kind::Struck.name()).unwrap_or(struck).trim_end();
    let woven = played_sound::woven_name(name);
    match played_sound::weave_kept(store, name, BREATH, halt) {
        Ok(file) => Ok(Woven::new(woven, &file, false)),
        Err(Refused::Taken(_)) => match store.load(&woven) {
            Ok(Some(there)) => Ok(Woven::new(woven, there.file(), true)),
            Ok(None) => Err(Refused::Taken(woven)),
            Err(why) => {
                tracing::warn!("{woven:?} is there and cannot be played: {why}");
                Err(Refused::Taken(woven))
            }
        },
        Err(no) => Err(no),
    }
}

/// Why there is no breath under the sound, and what the player can do. `play` is the button of the page
/// that plays the sound without one. More of why is in the log.
pub(super) fn in_words(no: &Refused, play: &str) -> String {
    match no {
        Refused::Taken(woven) => format!("There is a sound called “{woven}” already, and the app cannot read it. Make it again under another name."),
        Refused::Gone(struck) => format!("The sound “{struck}” is not there any more. Make it again under another name."),
        other => format!("The breath was not kept: {other}. Press {play} to hear the sound without one."),
    }
}
