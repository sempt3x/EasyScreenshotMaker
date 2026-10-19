//! egui side of the keymap: key events to [`KeyCode`]s and tooltips.
//!
//! The app turns off egui-winit's own clipboard shortcuts, so Ctrl+C/V/X
//! arrive as plain key events like every other shortcut (Ctrl+V must work
//! for any clipboard content, also copied files). While a text field has
//! the keyboard, [`text_clipboard_event`] turns them back into the
//! clipboard events text fields expect.

use eframe::egui::{Event, Key, Modifiers};

use crate::keymap::{self, Chord, Command, KeyCode};

/// The key of an egui key event; `None` for keys the keymap does not use.
/// egui reports the key the active layout produces (QWERTZ Z is `Key::Z`).
pub fn key_code(key: Key) -> Option<KeyCode> {
    Some(match key {
        Key::F1 => KeyCode::F(1),
        Key::F2 => KeyCode::F(2),
        Key::F3 => KeyCode::F(3),
        Key::F4 => KeyCode::F(4),
        Key::F5 => KeyCode::F(5),
        Key::F6 => KeyCode::F(6),
        Key::F7 => KeyCode::F(7),
        Key::F8 => KeyCode::F(8),
        Key::F9 => KeyCode::F(9),
        Key::F10 => KeyCode::F(10),
        Key::F11 => KeyCode::F(11),
        Key::F12 => KeyCode::F(12),
        Key::PrintScreen => KeyCode::PrintScreen,
        Key::Space => KeyCode::Space,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::Insert => KeyCode::Insert,
        Key::Escape => KeyCode::Escape,
        Key::Enter => KeyCode::Enter,
        Key::Delete => KeyCode::Delete,
        Key::Backspace => KeyCode::Backspace,
        Key::ArrowLeft => KeyCode::Left,
        Key::ArrowRight => KeyCode::Right,
        Key::ArrowUp => KeyCode::Up,
        Key::ArrowDown => KeyCode::Down,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::Tab => KeyCode::Tab,
        Key::OpenBracket => KeyCode::Char('['),
        Key::CloseBracket => KeyCode::Char(']'),
        Key::OpenCurlyBracket => KeyCode::Char('{'),
        Key::CloseCurlyBracket => KeyCode::Char('}'),
        Key::Plus => KeyCode::Char('+'),
        Key::Minus => KeyCode::Char('-'),
        Key::Equals => KeyCode::Char('='),
        Key::Comma => KeyCode::Char(','),
        other => {
            // Letters and digits: their name is the character.
            let mut chars = other.name().chars();
            let c = chars.next()?;
            if chars.next().is_some() || !c.is_ascii_alphanumeric() {
                return None;
            }
            KeyCode::Char(c)
        }
    })
}

/// Shift, Ctrl, Alt, the Windows key and the lock keys (egui reports them
/// as keys too).
pub fn is_modifier(key: Key) -> bool {
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
            | Key::CapsLock
            | Key::NumLock
            | Key::Fn
    )
}

/// The keymap chord of a key press.
pub fn chord(key: Key, modifiers: Modifiers) -> Option<Chord> {
    Some(Chord::new(
        key_code(key)?,
        modifiers.ctrl,
        modifiers.shift,
        modifiers.alt,
    ))
}

/// Ctrl+C / Ctrl+X / Ctrl+V (and the Insert variants) as the clipboard
/// event a focused text field reacts to; `paste` reads the clipboard text.
pub fn text_clipboard_event(
    key: Key,
    modifiers: Modifiers,
    paste: impl FnOnce() -> Option<String>,
) -> Option<Event> {
    let ctrl_only = modifiers.ctrl && !modifiers.shift && !modifiers.alt;
    if (ctrl_only && key == Key::C) || (ctrl_only && key == Key::Insert) {
        Some(Event::Copy)
    } else if (ctrl_only && key == Key::X)
        || (modifiers.shift && !modifiers.ctrl && key == Key::Delete)
    {
        Some(Event::Cut)
    } else if (ctrl_only && key == Key::V)
        || (modifiers.shift && !modifiers.ctrl && key == Key::Insert)
    {
        paste().map(|text| Event::Paste(text.replace("\r\n", "\n")))
    } else {
        None
    }
}

/// The tooltip of a command (with its shortcut).
pub fn tip(command: Command) -> String {
    keymap::tooltip(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egui_keys_to_key_codes() {
        assert_eq!(key_code(Key::Z), Some(KeyCode::Char('Z')));
        assert_eq!(key_code(Key::Num0), Some(KeyCode::Char('0')));
        assert_eq!(key_code(Key::Plus), Some(KeyCode::Char('+')));
        assert_eq!(key_code(Key::Escape), Some(KeyCode::Escape));
        assert_eq!(key_code(Key::F7), Some(KeyCode::F(7)));
        assert_eq!(key_code(Key::PageUp), Some(KeyCode::PageUp));
        assert_eq!(key_code(Key::F2), Some(KeyCode::F(2)));
        assert_eq!(key_code(Key::PrintScreen), Some(KeyCode::PrintScreen));
        assert_eq!(key_code(Key::F13), None);
        assert_eq!(key_code(Key::Pause), None);
    }

    #[test]
    fn chords_find_their_commands() {
        let undo = chord(Key::Z, Modifiers::CTRL).expect("chord");
        assert_eq!(keymap::lookup(undo), Some(Command::Undo));
        let previous = chord(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT).expect("chord");
        assert_eq!(keymap::lookup(previous), Some(Command::PreviousTab));
        let flip = chord(Key::V, Modifiers::CTRL | Modifiers::SHIFT).expect("chord");
        assert_eq!(keymap::lookup(flip), Some(Command::FlipVertical));
        // AltGr (Ctrl+Alt) + 8 gives `[` on German keyboards.
        let back = chord(Key::OpenBracket, Modifiers::CTRL | Modifiers::ALT).expect("chord");
        assert_eq!(keymap::lookup(back), Some(Command::SendBackward));
    }

    #[test]
    fn clipboard_keys_become_text_events() {
        assert_eq!(
            text_clipboard_event(Key::C, Modifiers::CTRL, || None),
            Some(Event::Copy)
        );
        assert_eq!(
            text_clipboard_event(Key::V, Modifiers::CTRL, || Some("a\r\nb".into())),
            Some(Event::Paste("a\nb".into()))
        );
        assert_eq!(
            text_clipboard_event(Key::V, Modifiers::CTRL | Modifiers::SHIFT, || None),
            None,
            "flip, not paste"
        );
        assert_eq!(text_clipboard_event(Key::Z, Modifiers::CTRL, || None), None);
    }
}
