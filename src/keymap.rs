//! Key chords and their bindings to Commands.
//!
//! Defaults avoid Ctrl+Shift combinations, which most terminals can't tell
//! apart from plain Ctrl. Users can rebind anything in the config
//! file's `[keybindings]` table, e.g. `"ctrl+t" = "find_in_project"`, or
//! unbind with `"ctrl+t" = ""`.

use std::collections::HashMap;
use std::fmt;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::command::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl KeyChord {
    /// Normalizes a terminal key event: Cmd (SUPER) aliases Ctrl, letters are
    /// lowercase with SHIFT recorded separately, and BackTab is Shift+Tab.
    pub fn from_event(key: &KeyEvent) -> Self {
        let mut mods = key.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT | KeyModifiers::SUPER);
        if mods.contains(KeyModifiers::SUPER) {
            mods.remove(KeyModifiers::SUPER);
            mods.insert(KeyModifiers::CONTROL);
        }
        let code = match key.code {
            KeyCode::Char(c) if c.is_ascii_uppercase() => {
                mods.insert(KeyModifiers::SHIFT);
                KeyCode::Char(c.to_ascii_lowercase())
            }
            KeyCode::BackTab => {
                mods.insert(KeyModifiers::SHIFT);
                KeyCode::Tab
            }
            other => other,
        };
        // Shift is only meaningful on letters and special keys, not on symbols
        // like '?' that already imply it.
        if let KeyCode::Char(c) = code
            && !c.is_ascii_alphabetic()
            && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            mods.remove(KeyModifiers::SHIFT);
        }
        KeyChord { code, mods }
    }

    /// Parses `"ctrl+shift+f"`, `"alt+z"`, `"f12"`, `"ctrl+pageup"`, `"ctrl+space"`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut mods = KeyModifiers::NONE;
        let parts: Vec<String> = s.split('+').map(|p| p.trim().to_ascii_lowercase()).collect();
        let (key, modifiers) = parts.split_last()?;
        for m in modifiers {
            mods |= match m.as_str() {
                "ctrl" | "control" | "cmd" | "super" => KeyModifiers::CONTROL,
                "alt" | "option" | "meta" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                _ => return None,
            };
        }
        let code = match key.as_str() {
            "space" => KeyCode::Char(' '),
            "tab" => KeyCode::Tab,
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "backspace" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "insert" | "ins" => KeyCode::Insert,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" => KeyCode::PageDown,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            k if k.len() > 1 && k.starts_with('f') => KeyCode::F(k[1..].parse().ok().filter(|n| (1..=24).contains(n))?),
            k if k.chars().count() == 1 => KeyCode::Char(k.chars().next()?),
            _ => return None,
        };
        Some(KeyChord { code, mods })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.contains(KeyModifiers::CONTROL) {
            f.write_str("Ctrl+")?;
        }
        if self.mods.contains(KeyModifiers::ALT) {
            f.write_str("Alt+")?;
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            f.write_str("Shift+")?;
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("Space"),
            KeyCode::Char(c) => write!(f, "{}", c.to_ascii_uppercase()),
            KeyCode::F(n) => write!(f, "F{n}"),
            KeyCode::PageUp => f.write_str("PgUp"),
            KeyCode::PageDown => f.write_str("PgDn"),
            KeyCode::Delete => f.write_str("Del"),
            other => write!(f, "{other:?}"),
        }
    }
}

const DEFAULTS: &[(&str, Command)] = &[
    ("ctrl+n", Command::NewDocument),
    ("ctrl+o", Command::OpenFile),
    ("ctrl+p", Command::QuickOpen),
    ("ctrl+s", Command::Save),
    ("ctrl+w", Command::CloseTab),
    ("ctrl+q", Command::Quit),
    ("ctrl+z", Command::Undo),
    ("ctrl+y", Command::Redo),
    ("ctrl+x", Command::Cut),
    ("ctrl+c", Command::Copy),
    ("ctrl+v", Command::Paste),
    ("ctrl+a", Command::SelectAll),
    ("ctrl+/", Command::ToggleComment),
    // Terminals without the kitty protocol send Ctrl+/ as the Ctrl+_ control
    // byte, which crossterm reports as Ctrl+_ in some cases and Ctrl+7 in others.
    ("ctrl+_", Command::ToggleComment),
    ("ctrl+7", Command::ToggleComment),
    ("ctrl+f", Command::Find),
    ("f3", Command::FindNext),
    ("shift+f3", Command::FindPrevious),
    ("ctrl+h", Command::Replace),
    ("ctrl+t", Command::FindInProject),
    ("ctrl+g", Command::GoToLine),
    ("f12", Command::GoToDefinition),
    ("ctrl+k", Command::Hover),
    ("ctrl+space", Command::Completion),
    ("alt+shift+f", Command::FormatDocument),
    ("f8", Command::Problems),
    ("ctrl+b", Command::ToggleExplorer),
    ("ctrl+e", Command::FocusExplorer),
    ("alt+z", Command::ToggleWordWrap),
    ("ctrl+pagedown", Command::NextTab),
    ("ctrl+pageup", Command::PreviousTab),
    ("f5", Command::RefreshExplorer),
    ("f1", Command::Help),
];

pub struct Keymap {
    bindings: HashMap<KeyChord, Command>,
}

impl Keymap {
    /// Defaults plus user overrides. Returns the keymap and any config errors.
    pub fn new(user: &HashMap<String, String>) -> (Self, Vec<String>) {
        let mut bindings: HashMap<KeyChord, Command> =
            DEFAULTS.iter().map(|(k, c)| (KeyChord::parse(k).expect("valid default chord"), *c)).collect();
        let mut errors = Vec::new();
        let mut user: Vec<_> = user.iter().collect();
        user.sort();
        for (chord, name) in user {
            let Some(k) = KeyChord::parse(chord) else {
                errors.push(format!("unknown key \"{chord}\""));
                continue;
            };
            if name.is_empty() {
                bindings.remove(&k);
            } else if let Some(c) = Command::from_name(name) {
                bindings.insert(k, c);
            } else {
                errors.push(format!("unknown command \"{name}\""));
            }
        }
        (Keymap { bindings }, errors)
    }

    pub fn get(&self, chord: &KeyChord) -> Option<Command> {
        self.bindings.get(chord).copied()
    }

    /// The chord shown next to `command` in menus (the shortest binding).
    pub fn chord_for(&self, command: Command) -> Option<KeyChord> {
        self.bindings.iter().filter(|(_, c)| **c == command).map(|(k, _)| *k).min_by_key(|k| (k.to_string().len(), k.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_displays() {
        let k = KeyChord::parse("Ctrl+Shift+F").unwrap();
        assert_eq!(k.code, KeyCode::Char('f'));
        assert_eq!(k.mods, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(k.to_string(), "Ctrl+Shift+F");
        assert_eq!(KeyChord::parse("f12").unwrap().code, KeyCode::F(12));
        assert_eq!(KeyChord::parse("ctrl+space").unwrap().to_string(), "Ctrl+Space");
        assert_eq!(KeyChord::parse("ctrl+/").unwrap().to_string(), "Ctrl+/");
        assert_eq!(KeyChord::parse("ctrl+_").unwrap().to_string(), "Ctrl+_");
        assert!(KeyChord::parse("hyper+x").is_none());
    }

    #[test]
    fn ctrl_slash_toggles_comments() {
        let (km, _) = Keymap::new(&HashMap::new());
        assert_eq!(km.get(&KeyChord::parse("ctrl+/").unwrap()), Some(Command::ToggleComment));
        assert_eq!(km.get(&KeyChord::parse("ctrl+_").unwrap()), Some(Command::ToggleComment));
        assert_eq!(km.get(&KeyChord::parse("ctrl+7").unwrap()), Some(Command::ToggleComment));
        assert_eq!(km.chord_for(Command::ToggleComment).unwrap().to_string(), "Ctrl+/");
    }

    #[test]
    fn events_normalize_super_and_uppercase() {
        let e = KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SUPER);
        assert_eq!(KeyChord::from_event(&e), KeyChord::parse("ctrl+shift+s").unwrap());
        let e = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(KeyChord::from_event(&e), KeyChord::parse("shift+tab").unwrap());
    }

    #[test]
    fn user_overrides_rebind_and_unbind() {
        let user = HashMap::from([
            ("ctrl+t".to_string(), "".to_string()),
            ("alt+p".to_string(), "quick_open".to_string()),
            ("ctrl+j".to_string(), "nope".to_string()),
        ]);
        let (km, errors) = Keymap::new(&user);
        assert_eq!(km.get(&KeyChord::parse("ctrl+t").unwrap()), None);
        assert_eq!(km.get(&KeyChord::parse("alt+p").unwrap()), Some(Command::QuickOpen));
        assert_eq!(errors.len(), 1);
        assert_eq!(km.chord_for(Command::Save).unwrap().to_string(), "Ctrl+S");
    }
}
