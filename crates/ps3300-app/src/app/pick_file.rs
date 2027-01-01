//! The system's own dialog for choosing WAVs or a folder. It opens beside the window and returns at once, so
//! the window keeps drawing and the synth's meters keep moving while it is up; the file chosen comes
//! through the receiver, and a dialog cancelled closes it with nothing sent. There is one on macOS;
//! elsewhere a file is dropped on the window or a folder path entered in Settings.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use eframe::egui::Context;

/// Whether the system has a dialog to open here.
pub const HAS_DIALOG: bool = cfg!(target_os = "macos");

/// What a page says of a file that is no WAV the app reads, and what helps. Why is in the log.
pub fn unread() -> String {
    format!("The app cannot read this file. Save it again as a WAV of 16, 24 or 32 bits, up to {} MB.", ps3300_mcp::voice_tools::MAX_WAV_BYTES >> 20)
}

#[cfg(target_os = "macos")]
enum Selection {
    Wav,
    Takes,
    Folder,
}

#[cfg(target_os = "macos")]
pub fn wav(ctx: &Context, message: &str) -> Option<Receiver<PathBuf>> {
    choose(ctx, message, Selection::Wav, |mut paths| paths.pop())
}

/// One selection keeps A/B labels with their original companion logs.
#[cfg(target_os = "macos")]
pub fn takes(ctx: &Context) -> Option<Receiver<Vec<PathBuf>>> {
    choose(ctx, "Select four or six original synth WAVs for the same phrase", Selection::Takes, Some)
}

/// Pre-fill a path only. Access requires a separate approval in Settings.
#[cfg(target_os = "macos")]
pub fn input_folder(ctx: &Context) -> Option<Receiver<PathBuf>> {
    let message = "Choose a folder of WAV or MIDI files. Review it in Settings before allowing access.";
    choose(ctx, message, Selection::Folder, |mut paths| paths.pop())
}

#[cfg(target_os = "macos")]
fn choose<T: 'static>(
    ctx: &Context, message: &str, selection: Selection, selected: fn(Vec<PathBuf>) -> Option<T>,
) -> Option<Receiver<T>> {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSArray, NSString};

    let Some(main) = MainThreadMarker::new() else {
        tracing::warn!("no file dialog: the window is not on the main thread");
        return None;
    };
    let panel = NSOpenPanel::openPanel(main);
    panel.setAllowsMultipleSelection(matches!(selection, Selection::Takes));
    panel.setMessage(Some(&NSString::from_str(message)));
    if matches!(selection, Selection::Folder) {
        panel.setCanChooseDirectories(true);
        panel.setCanChooseFiles(false);
        panel.setCanCreateDirectories(false);
    } else {
        // Its replacement names types through another framework for the same one extension.
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str("wav")])));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let (ctx, of) = (ctx.clone(), panel.clone());
    let done = RcBlock::new(move |how: NSModalResponse| {
        if how == NSModalResponseOK {
            let urls = of.URLs();
            let paths = (0..urls.count())
                .map(|i| urls.objectAtIndex(i).path().map(|p| PathBuf::from(p.to_string())))
                .collect::<Option<Vec<_>>>();
            if let Some(value) = paths.and_then(selected) {
                let _ = tx.send(value);
            }
        }
        ctx.request_repaint();
    });
    panel.beginWithCompletionHandler(&done);
    Some(rx)
}

#[cfg(not(target_os = "macos"))]
pub fn wav(_ctx: &Context, _message: &str) -> Option<Receiver<PathBuf>> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn takes(_ctx: &Context) -> Option<Receiver<Vec<PathBuf>>> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn input_folder(_ctx: &Context) -> Option<Receiver<PathBuf>> {
    None
}
