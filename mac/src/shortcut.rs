//! The global shortcut that brings the window forward from anywhere.

/// The key, in the accelerator form the shortcut plugin parses. Change it here only.
pub const SHOW: &str = "Control+Alt+M";

/// The key as the Mac writes it in menus: "Control+Alt+M" -> "⌃⌥M".
pub fn label(accel: &str) -> String {
    accel
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "control" | "ctrl" => "⌃".to_string(),
            "alt" | "option" => "⌥".to_string(),
            "shift" => "⇧".to_string(),
            "super" | "cmd" | "command" | "cmdorctrl" | "commandorcontrol" => "⌘".to_string(),
            _ => part.trim().to_ascii_uppercase(),
        })
        .collect()
}

/// The menu's first line when the shortcut could not be registered (another app holds it, or
/// the key does not parse); nothing when it works.
pub fn failure_line(registered: &Result<(), String>) -> Option<String> {
    registered
        .as_ref()
        .err()
        .map(|e| format!("Shortcut {} unavailable: {e}", label(SHOW)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_control_option_m() {
        assert_eq!(label(SHOW), "⌃⌥M");
        assert_eq!(label("Shift+Super+k"), "⇧⌘K");
    }

    #[test]
    fn the_key_parses_as_a_shortcut() {
        let s: tauri_plugin_global_shortcut::Shortcut = SHOW.parse().expect("SHOW parses");
        use tauri_plugin_global_shortcut::{Code, Modifiers};
        assert_eq!(s.mods, Modifiers::CONTROL | Modifiers::ALT);
        assert_eq!(s.key, Code::KeyM);
    }

    #[test]
    fn a_failed_registration_is_named_in_the_menu() {
        assert_eq!(failure_line(&Ok(())), None);
        assert_eq!(
            failure_line(&Err("already registered".into())).as_deref(),
            Some("Shortcut ⌃⌥M unavailable: already registered")
        );
    }
}
