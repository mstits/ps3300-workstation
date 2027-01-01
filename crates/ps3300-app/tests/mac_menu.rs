//! Exercise the process-local menu on the AppKit main thread, without a window or devices.

#[cfg(target_os = "macos")]
#[path = "../src/app/mac_menu.rs"]
mod mac_menu;

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let mut commands = mac_menu::Bar::install(|| {}).unwrap();
    commands.update(false, false, false, false);
    let bar = app.mainMenu().expect("workstation menu");
    let group = |i| bar.itemAtIndex(i).unwrap().submenu().unwrap();
    for (i, title) in ["File", "Edit", "View", "Window", "Help"].into_iter().enumerate() {
        assert_eq!(group(i as isize + 1).title().to_string(), title);
    }
    for title in ["About PS-3300 Workstation", "Hide PS-3300 Workstation", "Quit PS-3300 Workstation"] {
        assert!(group(0).itemWithTitle(&NSString::from_str(title)).is_some(), "{title}");
    }
    for (i, title, key) in [(0, "Settings…", ","), (1, "Close Window", "w"), (2, "Undo", "z"),
                            (2, "Cut", "x"), (2, "Copy", "c"), (2, "Paste", "v"), (2, "Find a Sound", "f")] {
        let item = group(i).itemWithTitle(&NSString::from_str(title)).unwrap();
        assert_eq!(item.keyEquivalent().to_string(), key);
    }
    let edit = group(2);
    let find = NSString::from_str("Find a Sound");
    edit.performActionForItemAtIndex(edit.indexOfItemWithTitle(&find));
    assert_eq!(commands.next(), Some(mac_menu::Action::Find));
    assert_eq!(commands.next(), None);
    commands.update(true, false, false, false);
    assert!(!edit.itemWithTitle(&find).unwrap().isEnabled());
    assert!(group(3).itemWithTitle(&NSString::from_str("Leave Stage")).unwrap().isEnabled());
    commands.update(false, true, false, false);
    assert!(!edit.itemWithTitle(&NSString::from_str("Undo")).unwrap().isEnabled());
    commands.update(false, false, true, false);
    assert!(edit.itemWithTitle(&NSString::from_str("Paste")).unwrap().isEnabled());
    assert!(!edit.itemWithTitle(&find).unwrap().isEnabled());
    for blocked in [false, true, false] {
        commands.update(false, false, false, blocked);
        for name in ["Undo", "Redo"] {
            assert_eq!(edit.itemWithTitle(&NSString::from_str(name)).unwrap().isEnabled(), !blocked);
        }
        assert!(edit.itemWithTitle(&find).unwrap().isEnabled());
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
