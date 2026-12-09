//! The window's menu bar: Tauri's default macOS menu (the app menu with Hide ⌘H and Quit ⌘Q,
//! File's Close Window ⌘W, Edit, View, Window with Minimize ⌘M), with Edit's Undo and Redo
//! replaced by the page's own: ⌘Z undoes the window's last action and ⇧⌘Z redoes the last undo
//! (the page's `undoKey`). Cut, Copy, Paste and Select All stay the system's.
//!
//! The two items are always enabled and keep the plain titles. Chosen by key or by click, each
//! runs a fixed script in the page; nothing from the page or the store goes into it. Under
//! `mc:` the page's keydown leaves ⌘Z and ⇧⌘Z to these items, so nothing runs twice.

use tauri::menu::{Menu, MenuItem, MenuItemKind};
use tauri::{AppHandle, Manager, Runtime};

/// One of the Edit menu's own items.
pub struct Item {
    pub id: &'static str,
    pub title: &'static str,
    /// In the accelerator form the menu parses.
    pub key: &'static str,
    /// Run in the page when the item is chosen. Fixed: never built from anything.
    pub script: &'static str,
}

pub const UNDO: Item = Item {
    id: "mc-undo",
    title: "Undo",
    key: "CmdOrCtrl+Z",
    script: "window.mcUndo && window.mcUndo()",
};

pub const REDO: Item = Item {
    id: "mc-redo",
    title: "Redo",
    key: "CmdOrCtrl+Shift+Z",
    script: "window.mcRedo && window.mcRedo()",
};

pub const ITEMS: [&Item; 2] = [&UNDO, &REDO];

/// The default menu with Edit's predefined Undo and Redo swapped for [`UNDO`] and [`REDO`], in
/// their places.
pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let menu = Menu::default(app)?;
    for kind in menu.items()? {
        let MenuItemKind::Submenu(edit) = kind else {
            continue;
        };
        if edit.text()? != "Edit" {
            continue;
        }
        for item in ITEMS {
            let at = edit.items()?.iter().position(|k| match k {
                MenuItemKind::Predefined(p) => p.text().is_ok_and(|t| t == item.title),
                _ => false,
            });
            if let Some(at) = at {
                edit.remove_at(at)?;
                let own = MenuItem::with_id(app, item.id, item.title, true, Some(item.key))?;
                edit.insert(&own, at)?;
            }
        }
    }
    Ok(menu)
}

/// A menu item was chosen: Undo or Redo runs its script in the page; the menu-bar menu's "Sound
/// for messages" flips the sound (menu events from the menu-bar menu come here too); anything
/// else is not ours.
pub fn chosen<R: Runtime>(app: &AppHandle<R>, id: &str) {
    if id == crate::sound::MENU_ID {
        crate::sound::toggle(app);
        return;
    }
    if let Some(item) = ITEMS.iter().find(|i| i.id == id)
        && let Some(w) = app.get_webview_window("main")
    {
        let _ = w.eval(item.script);
    }
}

/// The menu bar as lines, for probe mode: "<menu>: <kind> <title> [<key>]", one per item.
/// Predefined items carry the system's own key (Hide ⌘H, Quit ⌘Q, Close Window ⌘W,
/// Minimize ⌘M, ...); an own item shows the key it was given.
#[cfg(debug_assertions)]
pub fn describe<R: Runtime>(menu: &Menu<R>) -> Vec<String> {
    let mut out = Vec::new();
    for kind in menu.items().unwrap_or_default() {
        let MenuItemKind::Submenu(sub) = kind else {
            continue;
        };
        let name = sub.text().unwrap_or_default();
        for k in sub.items().unwrap_or_default() {
            let line = match &k {
                MenuItemKind::Predefined(p) => {
                    format!("predefined {}", p.text().unwrap_or_default())
                }
                MenuItemKind::MenuItem(m) => {
                    let key = ITEMS
                        .iter()
                        .find(|i| i.id == m.id().as_ref())
                        .map_or("?", |i| i.key);
                    format!(
                        "own {} {} {key}",
                        m.id().as_ref(),
                        m.text().unwrap_or_default()
                    )
                }
                _ => "other".to_string(),
            };
            out.push(format!("menu {name}: {line}"));
        }
    }
    out
}
