//! The window's menu bar: Tauri's default macOS menu (the app menu with Hide ⌘H and Quit ⌘Q,
//! File's Close Window ⌘W, Edit, View, Window with Minimize ⌘M), with Edit's Undo and Redo
//! replaced by the page's own: ⌘Z undoes the window's last action and ⇧⌘Z redoes the last undo
//! (the page's `undoKey`). Cut, Copy, Paste and Select All stay the system's.
//!
//! The two items are always enabled and keep the plain titles. Chosen by key or by click, each
//! runs a fixed script in the page; nothing from the page or the store goes into it. Under
//! `mc:` the page's keydown leaves ⌘Z and ⇧⌘Z to these items, so nothing runs twice.
//!
//! The hubs (slice 16): the Window menu ends with one check item per hub, the local hub (the
//! app's name) first and then each remote hub by its label, the one in the main window ticked;
//! choosing one shows it there. The menu-bar menu ([`tray`]) has the same items, then "Add hub
//! from copied link…" and "Remove hub". No key is added for any of them.

use tauri::menu::{CheckMenuItem, Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, Runtime, Wry};

/// A hub's check item's id: this and the hub's key.
pub const HUB: &str = "hub:";
/// "Add hub from copied link…".
pub const ADD: &str = "hub-add";
pub const ADD_TITLE: &str = "Add hub from copied link…";
/// One of "Remove hub"'s items: this and the hub's key.
pub const REMOVE: &str = "hub-remove:";
pub const REMOVE_TITLE: &str = "Remove hub";
/// "Open in a window of its own" and its items' id prefix (`hub-window:<key>`).
pub const WINDOW: &str = "hub-window:";
pub const WINDOW_TITLE: &str = "Open in a window of its own";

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
pub fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::default(app)?;
    for kind in menu.items()? {
        let MenuItemKind::Submenu(edit) = kind else {
            continue;
        };
        if edit.text()? == "Window" {
            edit.append(&PredefinedMenuItem::separator(app)?)?;
            for item in hub_items(app)? {
                edit.append(&item)?;
            }
            if let Some(sub) = window_submenu(app)? {
                edit.append(&sub)?;
            }
            continue;
        }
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

/// The hubs as check items: the local hub first, under the app's name, then each remote hub
/// by its label; the main window's hub ticked.
fn hub_items(app: &AppHandle) -> tauri::Result<Vec<CheckMenuItem<Wry>>> {
    let Some(hubs) = app.try_state::<crate::Hubs>() else {
        return Ok(Vec::new());
    };
    let list = hubs.list();
    let counts = app
        .try_state::<crate::CountTexts>()
        .map(|c| c.0.lock().unwrap().clone())
        .unwrap_or_default();
    let entry = |key: &str, label: &str| {
        crate::hub_entry(label, counts.get(key).map(String::as_str).unwrap_or(""))
    };
    let mut items = vec![CheckMenuItem::with_id(
        app,
        format!("{HUB}{}", crate::hubs::LOCAL),
        entry(crate::hubs::LOCAL, crate::app_name()),
        true,
        list.main == crate::hubs::LOCAL,
        None::<&str>,
    )?];
    for r in &list.remotes {
        items.push(CheckMenuItem::with_id(
            app,
            format!("{HUB}{}", r.key),
            entry(&r.key, &r.label),
            true,
            list.main == r.key,
            None::<&str>,
        )?);
    }
    Ok(items)
}

/// "Open in a window of its own": every hub but the main window's (a hub is shown in one
/// window at most), the local one first; none when there is no other hub.
fn window_submenu(app: &AppHandle) -> tauri::Result<Option<Submenu<Wry>>> {
    let Some(hubs) = app.try_state::<crate::Hubs>() else {
        return Ok(None);
    };
    let list = hubs.list();
    let mut entries = vec![(
        crate::hubs::LOCAL.to_string(),
        crate::app_name().to_string(),
    )];
    entries.extend(
        list.remotes
            .iter()
            .map(|r| (r.key.clone(), r.label.clone())),
    );
    entries.retain(|(key, _)| *key != list.main);
    if entries.is_empty() {
        return Ok(None);
    }
    let sub = Submenu::with_id(app, "hub-window", WINDOW_TITLE, true)?;
    for (key, label) in entries {
        sub.append(&MenuItem::with_id(
            app,
            format!("{WINDOW}{key}"),
            label,
            true,
            None::<&str>,
        )?)?;
    }
    Ok(Some(sub))
}

/// The menu-bar menu: the shortcut's failure (if it could not be had), Show, the hubs, "Open in a window of its own", "Add hub
/// from copied link…", "Remove hub" (when there is a remote hub), "Sound for messages", Quit.
pub fn tray(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let parts = app.state::<crate::TrayParts>();
    let failed = parts
        .failed
        .as_ref()
        .map(|line| MenuItem::with_id(app, "shortcut", line, false, None::<&str>))
        .transpose()?;
    let accel = parts.accel.then_some(crate::shortcut::SHOW);
    let show = MenuItem::with_id(
        app,
        "show",
        format!("Show {}", crate::app_name()),
        true,
        accel,
    )?;
    let hubs = hub_items(app)?;
    let windows = window_submenu(app)?;
    let add = MenuItem::with_id(app, ADD, ADD_TITLE, true, None::<&str>)?;
    let remotes = app
        .try_state::<crate::Hubs>()
        .map(|h| h.list().remotes)
        .unwrap_or_default();
    let remove = if remotes.is_empty() {
        None
    } else {
        let sub = Submenu::with_id(app, "hub-remove", REMOVE_TITLE, true)?;
        for r in &remotes {
            sub.append(&MenuItem::with_id(
                app,
                format!("{REMOVE}{}", r.key),
                format!("{} ({})", r.label, r.host),
                true,
                None::<&str>,
            )?)?;
        }
        Some(sub)
    };
    // Its events reach the app's own menu handler (menu::chosen).
    let sound_item = CheckMenuItem::with_id(
        app,
        crate::sound::MENU_ID,
        crate::sound::MENU_TITLE,
        true,
        app.state::<crate::sound::Sound>().is_on(),
        None::<&str>,
    )?;
    app.state::<crate::sound::Sound>()
        .set_item(sound_item.clone());
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let mut items: Vec<&dyn tauri::menu::IsMenuItem<Wry>> = Vec::new();
    if let Some(f) = &failed {
        items.push(f);
    }
    items.push(&show);
    items.push(&sep1);
    for h in &hubs {
        items.push(h);
    }
    if let Some(w) = &windows {
        items.push(w);
    }
    items.push(&add);
    if let Some(r) = &remove {
        items.push(r);
    }
    items.push(&sep2);
    items.push(&sound_item);
    items.push(&quit);
    Menu::with_items(app, &items)
}

/// Builds the menu bar and the menu-bar menu again, after the hubs changed (or a hub's tick
/// moved). Probe mode logs the menu bar each time (`menu …` lines).
pub fn refresh(app: &AppHandle) {
    match build(app) {
        Ok(m) => {
            #[cfg(debug_assertions)]
            for line in describe(&m) {
                crate::probe::write(&line);
            }
            if let Err(e) = app.set_menu(m) {
                crate::log(&format!("menu bar: {e}"));
            }
        }
        Err(e) => crate::log(&format!("menu bar: {e}")),
    }
    let icon = app.state::<crate::TrayHold>().0.lock().unwrap().clone();
    if let Some(icon) = icon {
        match tray(app) {
            Ok(m) => {
                let _ = icon.set_menu(Some(m));
            }
            Err(e) => crate::log(&format!("menu-bar menu: {e}")),
        }
    }
}

/// A menu item was chosen: Undo or Redo runs its script in the page; the menu-bar menu's "Sound
/// for messages" flips the sound (menu events from the menu-bar menu come here too); a hub's
/// item shows it in the main window; "Add hub…" and "Remove hub"'s items do that; anything else
/// is not ours.
pub fn chosen(app: &AppHandle, id: &str) {
    if id == crate::sound::MENU_ID {
        crate::sound::toggle(app);
        return;
    }
    if let Some(key) = id.strip_prefix(HUB) {
        crate::choose_hub(app, key);
        // A click flips a check item's tick by itself: the menus are built again, so the tick
        // is on the main window's hub whichever was clicked.
        refresh(app);
        return;
    }
    if let Some(key) = id.strip_prefix(WINDOW) {
        crate::open_hub_window(app, key);
        return;
    }
    if id == ADD {
        crate::add_hub(app);
        return;
    }
    if let Some(key) = id.strip_prefix(REMOVE) {
        crate::remove_hub(app, key);
        return;
    }
    if let Some(item) = ITEMS.iter().find(|i| i.id == id)
        && let Some(w) = crate::main_window(app)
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
                MenuItemKind::Check(c) => format!(
                    "check {} {} {}",
                    c.id().as_ref(),
                    c.text().unwrap_or_default(),
                    if c.is_checked().unwrap_or(false) {
                        "on"
                    } else {
                        "off"
                    }
                ),
                _ => "other".to_string(),
            };
            out.push(format!("menu {name}: {line}"));
        }
    }
    out
}
