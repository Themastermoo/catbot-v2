//! Native macOS application menu bar (App, Edit, Window).
//!
//! `tao` 0.37 does not install a default `NSMenu`, and `WKWebView` relies on the application's
//! main menu bar to dispatch standard Cmd+C / Cmd+V / Cmd+X / Cmd+A / Cmd+Z / Cmd+Q / Cmd+W
//! shortcuts through the Cocoa responder chain.

#![cfg(target_os = "macos")]

use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

fn add_item(
    menu: &NSMenu,
    mtm: MainThreadMarker,
    title: &str,
    action: objc2::runtime::Sel,
    key: &str,
    modifiers: Option<NSEventModifierFlags>,
) {
    let title = NSString::from_str(title);
    let key = NSString::from_str(key);
    // SAFETY: `NSMenuItem` is created on the main thread with valid `NSString`s and a standard
    // AppKit responder selector (`copy:`, `paste:`, `terminate:`, etc.).
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title,
            Some(action),
            &key,
        )
    };
    if let Some(mods) = modifiers {
        item.setKeyEquivalentModifierMask(mods);
    }
    menu.addItem(&item);
}

fn add_submenu(bar: &NSMenu, mtm: MainThreadMarker, title: &str, submenu: &NSMenu) {
    let empty = NSString::from_str("");
    let item_title = NSString::from_str(title);
    // SAFETY: `NSMenuItem` is created on the main thread with no action; submenu is owned by it.
    let container = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &item_title,
            None,
            &empty,
        )
    };
    container.setSubmenu(Some(submenu));
    bar.addItem(&container);
}

/// Installs the standard macOS menu bar on `NSApplication::sharedApplication`.
pub fn install() {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("catbot-v2: macOS menu bar skipped (not running on main thread)");
        return;
    };

    let main_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("MainMenu"));

    // Application menu ("Catbot V2")
    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Catbot V2"));
    add_item(&app_menu, mtm, "Hide Catbot V2", sel!(hide:), "h", None);
    add_item(
        &app_menu,
        mtm,
        "Hide Others",
        sel!(hideOtherApplications:),
        "h",
        Some(NSEventModifierFlags::Command | NSEventModifierFlags::Option),
    );
    add_item(&app_menu, mtm, "Show All", sel!(unhideAllApplications:), "", None);
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(&app_menu, mtm, "Quit Catbot V2", sel!(terminate:), "q", None);
    add_submenu(&main_menu, mtm, "Catbot V2", &app_menu);

    // Edit menu (enables Cmd+Z/X/C/V/A inside WKWebView)
    let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Edit"));
    add_item(&edit_menu, mtm, "Undo", sel!(undo:), "z", None);
    add_item(
        &edit_menu,
        mtm,
        "Redo",
        sel!(redo:),
        "z",
        Some(NSEventModifierFlags::Command | NSEventModifierFlags::Shift),
    );
    edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(&edit_menu, mtm, "Cut", sel!(cut:), "x", None);
    add_item(&edit_menu, mtm, "Copy", sel!(copy:), "c", None);
    add_item(&edit_menu, mtm, "Paste", sel!(paste:), "v", None);
    add_item(&edit_menu, mtm, "Select All", sel!(selectAll:), "a", None);
    add_submenu(&main_menu, mtm, "Edit", &edit_menu);

    // Window menu
    let window_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Window"));
    add_item(&window_menu, mtm, "Minimize", sel!(performMiniaturize:), "m", None);
    add_item(&window_menu, mtm, "Close", sel!(performClose:), "w", None);
    add_submenu(&main_menu, mtm, "Window", &window_menu);

    let app = NSApplication::sharedApplication(mtm);
    app.setMainMenu(Some(&main_menu));
}
