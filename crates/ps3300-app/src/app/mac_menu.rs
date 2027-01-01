//! The application owns one menu bar. Only the window handles its requests.

use std::sync::{Arc, mpsc};

use muda::accelerator::{Accelerator, CMD_OR_CTRL, Code, Modifiers};
use ps3300_mcp::{APP_NAME, NOT_KORG};
use muda::{AboutMetadata, Menu, MenuEvent, MenuEventHandler, MenuItem, PredefinedMenuItem as System, Submenu};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Settings, SaveAs, Undo, Redo, Cut, Copy, Paste, SelectAll, Find, Stage, Lab, Idea,
    Instrument, Morph, Vowels, Voices, Glass, History, Start, Panic,
}

impl Action {
    pub fn available(self, stage: bool, popup: bool, typing: bool, history_blocked: bool) -> bool {
        use Action::*;
        match self {
            Settings | Panic => true,
            Cut | Paste | SelectAll => typing,
            Copy => true,
            Undo | Redo => !history_blocked && (!popup || typing),
            Stage => !popup && !typing,
            Find | Idea => !stage && !popup && !typing,
            _ => !stage && !popup,
        }
    }
}

pub struct Bar {
    _menu: Menu,
    items: Vec<(Action, MenuItem)>,
    requests: mpsc::Receiver<Action>,
    previous: Option<MenuEventHandler>,
    state: Option<(bool, bool, bool, bool)>,
}

impl Bar {
    pub fn install(wake: impl Fn() + Send + Sync + 'static) -> muda::Result<Self> {
        use Action::*;
        use Code::{Comma, KeyA, KeyC, KeyF, KeyI, KeyS, KeyV, KeyX, KeyZ};
        let command = |key| Some(Accelerator::new(CMD_OR_CTRL, key));
        let shift = |key| Some(Accelerator::new(CMD_OR_CTRL | Modifiers::SHIFT, key));
        let mut items = Vec::new();
        let mut item = |action, title: &str, key| {
            let it = MenuItem::new(title, true, key);
            items.push((action, it.clone()));
            it
        };
        let about = AboutMetadata {
            name: Some(APP_NAME.into()),
            version: Some(ps3300_mcp::BUILD_VERSION.into()),
            credits: Some(NOT_KORG.into()),
            ..Default::default()
        };
        let app = Submenu::with_items(APP_NAME, true, &[
            &System::about(Some(&format!("About {APP_NAME}")), Some(about)),
            &System::separator(),
            &item(Settings, "Settings…", command(Comma)),
            &System::separator(),
            &System::services(None),
            &System::separator(),
            &System::hide(Some(&format!("Hide {APP_NAME}"))),&System::hide_others(None), &System::show_all(None),
            &System::separator(),
            &System::quit(Some(&format!("Quit {APP_NAME}"))),
        ])?;
        let file = Submenu::with_items("File", true, &[
            &item(SaveAs, "Save Preset As…", shift(KeyS)),
            &System::separator(), &System::close_window(Some("Close Window")),
        ])?;
        let edit = Submenu::with_items("Edit", true, &[
            &item(Undo, "Undo", command(KeyZ)), &item(Redo, "Redo", shift(KeyZ)),
            &System::separator(),
            &item(Cut, "Cut", command(KeyX)), &item(Copy, "Copy", command(KeyC)),
            &item(Paste, "Paste", command(KeyV)), &item(SelectAll, "Select All", command(KeyA)),
            &System::separator(), &item(Find, "Find a Sound", command(KeyF)),
        ])?;
        let view = Submenu::with_items("View", true, &[
            &item(Stage, "Enter Stage", shift(KeyF)),
            &item(Lab, "Sound Lab", None), &item(Idea, "Sound Idea", shift(KeyI)),
            &item(Instrument, "My PS-3300", None), &System::separator(),
            &item(Morph, "XY Morph", None), &item(Vowels, "Vowel Chart", None),
            &item(Voices, "Voice Field", None), &item(Glass, "Listening Glass", None),
            &item(History, "Notices", None), &System::separator(),
            &item(Panic, "Panic (Stop All Notes)", None),
        ])?;
        let window = Submenu::with_items("Window", true, &[&System::minimize(None), &System::zoom(None)])?;
        let help = Submenu::with_items("Help", true, &[&item(Start, "Start Here", None)])?;
        let menu = Menu::with_items(&[&app, &file, &edit, &view, &window, &help])?;
        let ids: Vec<_> = items.iter().map(|(a, it)| (it.id().clone(), *a)).collect();
        let (send, requests) = mpsc::channel();
        let previous = MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if let Some((_, action)) = ids.iter().find(|(id, _)| id == event.id())
                && send.send(*action).is_ok()
            {
                wake();
            }
        })));
        menu.init_for_nsapp();
        window.set_as_windows_menu_for_nsapp();
        help.set_as_help_menu_for_nsapp();
        Ok(Self { _menu: menu, items, requests, previous, state: None })
    }

    pub fn next(&self) -> Option<Action> {
        self.requests.try_recv().ok()
    }

    pub fn update(&mut self, stage: bool, popup: bool, typing: bool, history_blocked: bool) {
        let state = Some((stage, popup, typing, history_blocked));
        if self.state == state {
            return;
        }
        for (action, item) in &self.items {
            item.set_enabled(action.available(stage, popup, typing, history_blocked));
            if *action == Action::Stage {
                item.set_text(if stage { "Leave Stage" } else { "Enter Stage" });
            }
        }
        self.state = state;
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(self.previous.take());
    }
}
