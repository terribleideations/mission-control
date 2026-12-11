//! The Mac's own window tabs for the hubs (slice 17): each open hub is a window of its own, and
//! the app puts them in one tab group whatever the "Prefer tabs" setting says. Tauri gives a
//! window a tabbing identifier only; the rest is AppKit, through objc2's typed calls (objc2,
//! objc2-app-kit and objc2-foundation, at the versions tao already uses).
//!
//! - [`join`]: a window joins another's tab group (`setTabbingMode:`, `addTabbedWindow:ordered:`).
//! - [`set_title`]: a tab's own title (`NSWindowTab.title`); the window keeps its title.
//! - [`select`]: a window's tab comes to the front of its group (`NSWindowTabGroup.selectedWindow`).
//! - [`group_size`]: how many windows share a window's tab group (`NSWindowTabGroup.windows`).
//! - [`install_plus`]: the tab bar's "+" (AppKit shows it when the responder chain answers
//!   `newWindowForTab:`); the method is added to the app delegate's class, and calls back.

use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSApplication, NSWindow, NSWindowOrderingMode, NSWindowTabbingMode};
use objc2_foundation::NSString;

/// The tabbing identifier every hub window shares.
pub const GROUP: &str = "local.missioncontrol.window.hubs";

/// The window behind a Tauri window. Main thread only.
fn ns(w: &tauri::WebviewWindow) -> Option<&NSWindow> {
    let p = w.ns_window().ok()?;
    // SAFETY: Tauri's ns_window is the window's NSWindow, alive as long as the Tauri window.
    (!p.is_null()).then(|| unsafe { &*p.cast::<NSWindow>() })
}

/// `window` joins `to`'s tab group, as a tab after it, whatever the system's tab setting.
pub fn join(to: &tauri::WebviewWindow, window: &tauri::WebviewWindow) -> bool {
    let (Some(a), Some(b)) = (ns(to), ns(window)) else {
        return false;
    };
    a.setTabbingMode(NSWindowTabbingMode::Preferred);
    b.setTabbingMode(NSWindowTabbingMode::Preferred);
    a.addTabbedWindow_ordered(b, NSWindowOrderingMode::Above);
    true
}

/// The tab's own title (the window keeps its title).
pub fn set_title(window: &tauri::WebviewWindow, title: &str) {
    if let Some(w) = ns(window) {
        w.tab().setTitle(Some(&NSString::from_str(title)));
    }
}

/// The tab's title, as AppKit has it.
#[cfg(debug_assertions)]
pub fn title(window: &tauri::WebviewWindow) -> String {
    ns(window)
        .map(|w| w.tab().title().to_string())
        .unwrap_or_default()
}

/// Brings `window`'s tab to the front of its group.
pub fn select(window: &tauri::WebviewWindow) {
    if let Some(w) = ns(window)
        && let Some(g) = w.tabGroup()
    {
        g.setSelectedWindow(Some(w));
    }
}

/// How many windows share `window`'s tab group (1 when it is alone).
pub fn group_size(window: &tauri::WebviewWindow) -> usize {
    ns(window)
        .and_then(|w| w.tabGroup())
        .map(|g| g.windows().count())
        .unwrap_or(1)
}

/// Whether `window`'s tab bar is showing (AppKit hides it with one tab).
#[cfg(debug_assertions)]
pub fn bar_visible(window: &tauri::WebviewWindow) -> bool {
    ns(window)
        .and_then(|w| w.tabGroup())
        .is_some_and(|g| g.isTabBarVisible())
}

/// What the "+" calls, once installed.
static PLUS: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

extern "C-unwind" fn new_window_for_tab(_this: &AnyObject, _cmd: Sel, _sender: *mut AnyObject) {
    if let Some(f) = PLUS.get() {
        f();
    }
}

/// Gives the tab bar its "+": `newWindowForTab:` on the app delegate's class, calling `f`.
/// Returns whether the app delegate now answers it.
pub fn install_plus(mtm: MainThreadMarker, f: impl Fn() + Send + Sync + 'static) -> bool {
    let _ = PLUS.set(Box::new(f));
    let app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = app.delegate() else {
        return false;
    };
    let object: &AnyObject = delegate.as_ref();
    let class: &AnyClass = object.class();
    let selector = sel!(newWindowForTab:);
    if !class.responds_to(selector) {
        // SAFETY: the method's signature matches `v@:@` (no return, self, _cmd, one object),
        // and the function lives for the whole run.
        unsafe {
            objc2::ffi::class_addMethod(
                (class as *const AnyClass).cast_mut(),
                selector,
                std::mem::transmute::<
                    extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject),
                    objc2::runtime::Imp,
                >(new_window_for_tab),
                c"v@:@".as_ptr(),
            );
        }
    }
    class.responds_to(selector)
}

/// Calls the "+" as AppKit would (probe mode: the button cannot be clicked in a test).
#[cfg(debug_assertions)]
pub fn press_plus(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    if let Some(delegate) = app.delegate() {
        let object: &AnyObject = delegate.as_ref();
        // SAFETY: newWindowForTab: takes one object (nil here) and returns nothing.
        let _: () =
            unsafe { objc2::msg_send![object, newWindowForTab: std::ptr::null_mut::<AnyObject>()] };
    }
}
