//! The window's notifications. The page decides when one is due: the same rule as the browser
//! (an item the store alerted because it became `now`, once per alert), and in the window it
//! calls the `notify` command instead of a browser `Notification`. This side checks what the
//! page sends, posts at most one notification per alert in a run (an item, and the time the
//! store alerted it: an item returned to the queue at `now` alerts again with a new time), and
//! remembers which item each notification is for, so a click can open it.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// The notification's body, as the browser's.
pub const BODY: &str = "Marked now.";

/// The notification's body for a hub named `name` when the app has `hubs` hubs: [`BODY`] with
/// one, as it always was; with two or more, the hub's name after it ("Marked now · Work
/// Control").
pub fn body(hubs: usize, name: &str) -> String {
    if hubs >= 2 {
        format!("Marked now · {name}")
    } else {
        BODY.to_string()
    }
}

/// Longest item id accepted (the store's ids are a letter, a dash and a number).
const MAX_ID: usize = 40;
/// Longest title shown, in characters.
const MAX_TITLE: usize = 160;

/// The alert's time from the page (`alertedAt`, RFC 3339 as the store writes it): digits,
/// letters, `-`, `:`, `.` and `+`, at most 40 characters. Anything else is refused.
pub fn valid_alert_time(at: &str) -> bool {
    !at.is_empty()
        && at.len() <= 40
        && at
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'.' | b'+'))
}

/// An item id from the page: letters, digits and dashes only, as the store makes them. Anything
/// else is refused, so it can go into the page's script (quoted) and the log as it is.
pub fn valid_item_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The notification's title, as the browser's: "<id> · <title>", the title without control
/// characters and cut to [`MAX_TITLE`] characters.
pub fn title(item: &str, title: &str) -> String {
    let clean: String = title.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    let mut t: String = clean.chars().take(MAX_TITLE).collect();
    if clean.chars().count() > MAX_TITLE {
        t.push('…');
    }
    format!("{item} · {t}")
}

/// Notification id -> its hub and item, and the alerts (hub, item and alert time) already
/// notified in this run. Item ids repeat across hubs, so each is kept with its hub (slice 16).
#[derive(Default)]
pub struct Registry {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    last: i32,
    items: HashMap<i32, (String, String)>,
    posted: HashSet<String>,
}

impl Registry {
    /// A new notification id for the alert of `hub`'s `item` at `at`, or `None` when this run
    /// has already notified that alert (the page's own rule already says once per alert; this
    /// holds even if the page is reloaded). A new alert time for the same item is a new alert.
    pub fn record(&self, hub: &str, item: &str, at: &str) -> Option<i32> {
        let mut g = self.inner.lock().unwrap();
        if !g.posted.insert(format!("{hub}/{item}@{at}")) {
            return None;
        }
        g.last += 1;
        let id = g.last;
        g.items.insert(id, (hub.to_string(), item.to_string()));
        Some(id)
    }

    /// The hub and item notification `id` was for.
    pub fn item(&self, id: i32) -> Option<(String, String)> {
        self.inner.lock().unwrap().items.get(&id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_names_the_hub_only_when_there_are_several() {
        assert_eq!(body(1, "Work Control"), "Marked now.");
        assert_eq!(body(2, "Work Control"), "Marked now · Work Control");
        assert_eq!(body(3, "Home"), "Marked now · Home");
    }

    #[test]
    fn item_ids_are_letters_digits_and_dashes() {
        assert!(valid_item_id("Q-2"));
        assert!(valid_item_id("D-1234"));
        assert!(!valid_item_id(""));
        assert!(!valid_item_id("Q-2'); alert(1); ('"));
        assert!(!valid_item_id("Q 2"));
        assert!(!valid_item_id("Q-2\n"));
        assert!(!valid_item_id("É-1"));
        assert!(!valid_item_id(&"A".repeat(41)));
        assert!(valid_item_id(&"A".repeat(40)));
    }

    #[test]
    fn title_is_id_dot_title_clean_and_cut() {
        assert_eq!(
            title("Q-2", "Approve the deploy?"),
            "Q-2 · Approve the deploy?"
        );
        assert_eq!(title("Q-2", "  two\nlines\t "), "Q-2 · twolines");
        let long = "é".repeat(200);
        let t = title("D-1", &long);
        assert_eq!(t, format!("D-1 · {}…", "é".repeat(160)));
        assert_eq!(
            title("D-1", &"x".repeat(160)),
            format!("D-1 · {}", "x".repeat(160))
        );
    }

    #[test]
    fn one_notification_per_alert_and_each_click_finds_its_item() {
        let r = Registry::default();
        let t1 = "2026-12-04T10:00:00.000Z";
        let t2 = "2026-12-05T09:30:00.000Z";
        let l = "localhost";
        let it = |h: &str, i: &str| Some((h.to_string(), i.to_string()));
        assert_eq!(r.record(l, "Q-2", t1), Some(1));
        assert_eq!(r.record(l, "D-5", t1), Some(2));
        assert_eq!(r.record(l, "Q-2", t1), None);
        assert_eq!(r.item(1), it(l, "Q-2"));
        assert_eq!(r.item(2), it(l, "D-5"));
        assert_eq!(r.item(3), None);
        assert_eq!(r.record(l, "Q-3", t1), Some(3));
        // Returned to the queue at now: a new alert time, a new notification.
        assert_eq!(r.record(l, "Q-2", t2), Some(4));
        assert_eq!(r.item(4), it(l, "Q-2"));
        // The same id and time on another hub is another item.
        let h = "h0123456789abcdef";
        assert_eq!(r.record(h, "Q-2", t2), Some(5));
        assert_eq!(r.item(5), it(h, "Q-2"));
        assert_eq!(r.record(h, "Q-2", t2), None);
    }

    #[test]
    fn alert_times_are_checked() {
        assert!(valid_alert_time("2026-12-04T10:00:00.000Z"));
        assert!(valid_alert_time("2026-12-04T10:00:00+01:00"));
        assert!(!valid_alert_time(""));
        assert!(!valid_alert_time("2026-12-04T10:00:00Z'); x('"));
        assert!(!valid_alert_time("2026 12 04"));
        assert!(!valid_alert_time(&"1".repeat(41)));
    }
}
