//! Remote hubs' device tokens, in the macOS Keychain (slice 16): one generic password item per
//! hub, the service [`SERVICE`] and the account the hub's key. The token is never written to a
//! file, a log, an error message or the page; it is read for each request that needs it.
//!
//! Probe mode (debug builds, tests) uses [`TEST_SERVICE`] instead, so a test never reads or
//! touches the app's real items; the tests delete what they create.

use security_framework::passwords;

/// The app's items.
pub const SERVICE: &str = "local.missioncontrol.window.hub";
/// The items of tests and probe mode only.
pub const TEST_SERVICE: &str = "local.missioncontrol.window.test-only";

fn service() -> &'static str {
    #[cfg(debug_assertions)]
    if crate::probe::on() {
        return TEST_SERVICE;
    }
    SERVICE
}

/// Keeps `token` for the hub `key`, replacing any token it had.
pub fn save(key: &str, token: &str) -> Result<(), String> {
    save_in(service(), key, token)
}

/// The token kept for the hub `key`, if any.
pub fn token(key: &str) -> Option<String> {
    token_in(service(), key)
}

/// Forgets the token of the hub `key`. Whether there was one.
pub fn forget(key: &str) -> bool {
    forget_in(service(), key)
}

// The Keychain's own errors are not passed on: they never hold the token, but they are not
// words for the user either.
fn save_in(service: &str, key: &str, token: &str) -> Result<(), String> {
    passwords::set_generic_password(service, key, token.as_bytes())
        .map_err(|e| format!("the Keychain refused to keep the token (code {})", e.code()))
}

fn token_in(service: &str, key: &str) -> Option<String> {
    passwords::get_generic_password(service, key)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
}

fn forget_in(service: &str, key: &str) -> bool {
    passwords::delete_generic_password(service, key).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_kept_read_replaced_and_forgotten() {
        // A throwaway item under the test-only service, deleted before the test ends.
        let key = format!("h-test-{}", std::process::id());
        let _ = forget_in(TEST_SERVICE, &key);
        assert_eq!(token_in(TEST_SERVICE, &key), None);
        save_in(TEST_SERVICE, &key, "first").unwrap();
        assert_eq!(token_in(TEST_SERVICE, &key).as_deref(), Some("first"));
        save_in(TEST_SERVICE, &key, "second").unwrap();
        assert_eq!(token_in(TEST_SERVICE, &key).as_deref(), Some("second"));
        assert!(forget_in(TEST_SERVICE, &key));
        assert!(!forget_in(TEST_SERVICE, &key));
        assert_eq!(token_in(TEST_SERVICE, &key), None);
    }
}
