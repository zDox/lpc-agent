//! Hotkey string normalisation for the `global-hotkey` parser ("Ctrl+Alt+S" → "ctrl+alt+KeyS").

use std::time::Duration;

/// The controller replaces hotkey times more than 120 s off by its own "now" (wrong moment).
const MAX_AGE_S: u64 = 110;

/// Controller time of a press that happened `age` ago (it waits while the agent is disconnected).
/// `None` if that moment has already left the ring buffer.
pub fn pressed_at(now_ms: i64, age: Duration, buffer_s: u32) -> Option<i64> {
    (age <= Duration::from_secs(u64::from(buffer_s).min(MAX_AGE_S)))
        .then(|| now_ms - age.as_millis() as i64)
}

pub fn normalize(s: &str) -> String {
    let parts: Vec<&str> = s
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let n = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i + 1 < n {
                match p.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => "ctrl".to_string(),
                    "alt" => "alt".to_string(),
                    "shift" => "shift".to_string(),
                    "win" | "super" | "meta" => "super".to_string(),
                    other => other.to_string(),
                }
            } else if p.len() == 1 && p.as_bytes()[0].is_ascii_alphabetic() {
                format!("Key{}", p.to_ascii_uppercase())
            } else if p.len() == 1 && p.as_bytes()[0].is_ascii_digit() {
                format!("Digit{p}")
            } else {
                (*p).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_keeps_its_own_time_until_it_left_the_buffer() {
        let s = Duration::from_secs;
        assert_eq!(pressed_at(100_000, s(0), 30), Some(100_000));
        assert_eq!(pressed_at(100_000, s(25), 30), Some(75_000));
        assert_eq!(pressed_at(100_000, s(31), 30), None);
        assert_eq!(pressed_at(500_000, s(111), 300), None);
    }

    #[test]
    fn letters_digits_and_function_keys() {
        assert_eq!(normalize("Ctrl+Alt+S"), "ctrl+alt+KeyS");
        assert_eq!(normalize("control + shift + 7"), "ctrl+shift+Digit7");
        assert_eq!(normalize("Ctrl+F9"), "ctrl+F9");
        assert_eq!(normalize("Win+Alt+x"), "super+alt+KeyX");
    }
}
