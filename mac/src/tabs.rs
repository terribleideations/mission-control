//! The Mac's own window tabs for the hubs (slice 17): each open hub is a window of its own, and
//! the app puts them in one tab group whatever the "Prefer tabs" setting says. Tauri gives a
//! window a tabbing identifier only; the rest is AppKit, through objc2's typed calls (objc2,
//! objc2-app-kit and objc2-foundation, at the versions tao already uses).
//!
//! - [`join`]: a window joins another's tab group (`setTabbingMode:`, `addTabbedWindow:ordered:`).
//! - [`set_title`]: a tab's own title (`NSWindowTab.title`); the window keeps its title.
//! - [`select`]: a window's tab comes to the front of its group (`NSWindowTabGroup.selectedWindow`).
//! - [`show_bar`]: a window's tab bar shown or hidden (`toggleTabBar:`).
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

/// The window behind a Tauri window. Main thread only: every caller below is on it (the
/// changes through [`on_main`], the readings from the probe's main-thread calls).
fn ns(w: &tauri::WebviewWindow) -> Option<&NSWindow> {
    let p = w.ns_window().ok()?;
    // SAFETY: Tauri's ns_window is the window's NSWindow, alive as long as the Tauri window.
    (!p.is_null()).then(|| unsafe { &*p.cast::<NSWindow>() })
}

/// Runs `f` on the main thread (AppKit's only): now if this is it, else queued there. Menu
/// choices from the probe, Add hub and the counts come from other threads.
fn on_main(window: &tauri::WebviewWindow, f: impl FnOnce() + Send + 'static) {
    if MainThreadMarker::new().is_some() {
        f();
    } else {
        let _ = window.run_on_main_thread(f);
    }
}

/// `window` joins `to`'s tab group, as a tab after it, whatever the system's tab setting.
pub fn join(to: &tauri::WebviewWindow, window: &tauri::WebviewWindow) {
    let (to, w) = (to.clone(), window.clone());
    on_main(window, move || {
        let (Some(a), Some(b)) = (ns(&to), ns(&w)) else {
            return;
        };
        a.setTabbingMode(NSWindowTabbingMode::Preferred);
        b.setTabbingMode(NSWindowTabbingMode::Preferred);
        a.addTabbedWindow_ordered(b, NSWindowOrderingMode::Above);
    });
}

/// The tab's own title (the window keeps its title).
pub fn set_title(window: &tauri::WebviewWindow, title: &str) {
    let (w, title) = (window.clone(), title.to_string());
    on_main(window, move || {
        if let Some(n) = ns(&w) {
            n.tab().setTitle(Some(&NSString::from_str(&title)));
        }
    });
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
    let w = window.clone();
    on_main(window, move || {
        if let Some(n) = ns(&w)
            && let Some(g) = n.tabGroup()
        {
            g.setSelectedWindow(Some(n));
        }
    });
}

/// Shows or hides `window`'s tab bar (`toggleTabBar:` when it is not as asked). A window torn
/// out of the group, alone, has no tab bar of its own, so nothing to drag back onto the
/// group's bar: while two or more hubs are open every hub window shows its bar.
pub fn show_bar(window: &tauri::WebviewWindow, show: bool) {
    let w = window.clone();
    on_main(window, move || {
        if let Some(n) = ns(&w)
            && let Some(g) = n.tabGroup()
            && g.isTabBarVisible() != show
        {
            n.toggleTabBar(None);
        }
    });
}

/// Moves `window`'s tab out into a window of its own, as the tab's own menu does (probe mode).
#[cfg(debug_assertions)]
pub fn tear_out(window: &tauri::WebviewWindow) {
    let w = window.clone();
    on_main(window, move || {
        if let Some(n) = ns(&w) {
            n.moveTabToNewWindow(None);
        }
    });
}

/// How many windows share `window`'s tab group (1 when it is alone).
#[cfg(debug_assertions)]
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

/// Whether `window`'s tab bar has its "+" (AppKit's new-tab button, found by class name in the
/// window's frame view).
#[cfg(debug_assertions)]
pub fn has_plus(window: &tauri::WebviewWindow) -> bool {
    use objc2_app_kit::NSView;
    fn find(v: &NSView, depth: usize) -> bool {
        let object: &AnyObject = v.as_ref();
        if object.class().name().to_bytes().ends_with(b"NewTabButton") {
            return true;
        }
        depth < 12 && v.subviews().iter().any(|s| find(&s, depth + 1))
    }
    ns(window)
        .and_then(|w| w.contentView())
        // SAFETY: the content view's superview is the window's frame view, alive with it.
        .and_then(|c| unsafe { c.superview() })
        .is_some_and(|frame| find(&frame, 0))
}

/// What the "+" calls, once installed.
static PLUS: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

extern "C-unwind" fn new_window_for_tab(_this: &AnyObject, _cmd: Sel, _sender: *mut AnyObject) {
    if let Some(f) = PLUS.get() {
        f();
    }
}

/// Gives the tab bar its "+": `newWindowForTab:` on the app delegate's class, calling `f`.
/// Returns whether the app delegate now answers it. Call it before any tab bar is made: AppKit
/// decides a bar's "+" when it makes the bar (found at the user's look).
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

/// Presses the "+" (probe mode: the button cannot be clicked in a test): if the app delegate
/// answers `newWindowForTab:`, what AppKit would call.
#[cfg(debug_assertions)]
pub fn press_plus(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let answers = app.delegate().is_some_and(|d| {
        let object: &AnyObject = d.as_ref();
        object.class().responds_to(sel!(newWindowForTab:))
    });
    if answers && let Some(f) = PLUS.get() {
        f();
    }
}
