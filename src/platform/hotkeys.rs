//! System-wide capture hotkeys.
//!
//! On Windows the manager must be created on a thread that runs a message
//! loop (the UI thread); events are delivered on that thread.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::capture::CaptureMode;
use crate::keymap::{Binding, Chord, Command, KeyCode};

/// The OS hotkey and capture mode for a global binding (`None` if it
/// cannot be a global hotkey).
fn global_hotkey(chord: Chord, command: Command) -> Option<(HotKey, CaptureMode)> {
    let mode = match command {
        Command::CaptureRegion => CaptureMode::Region,
        Command::CaptureScreen => CaptureMode::FullScreen,
        Command::CaptureWindow => CaptureMode::ActiveWindow,
        _ => return None,
    };
    if !chord.can_be_global() {
        return None;
    }
    let mut mods = Modifiers::empty();
    mods.set(Modifiers::CONTROL, chord.ctrl);
    mods.set(Modifiers::SHIFT, chord.shift);
    mods.set(Modifiers::ALT, chord.alt);
    Some((
        HotKey::new((!mods.is_empty()).then_some(mods), key_code(chord.key)?),
        mode,
    ))
}

/// The OS key code of a keymap key.
fn key_code(key: KeyCode) -> Option<Code> {
    const LETTERS: [Code; 26] = [
        Code::KeyA,
        Code::KeyB,
        Code::KeyC,
        Code::KeyD,
        Code::KeyE,
        Code::KeyF,
        Code::KeyG,
        Code::KeyH,
        Code::KeyI,
        Code::KeyJ,
        Code::KeyK,
        Code::KeyL,
        Code::KeyM,
        Code::KeyN,
        Code::KeyO,
        Code::KeyP,
        Code::KeyQ,
        Code::KeyR,
        Code::KeyS,
        Code::KeyT,
        Code::KeyU,
        Code::KeyV,
        Code::KeyW,
        Code::KeyX,
        Code::KeyY,
        Code::KeyZ,
    ];
    const DIGITS: [Code; 10] = [
        Code::Digit0,
        Code::Digit1,
        Code::Digit2,
        Code::Digit3,
        Code::Digit4,
        Code::Digit5,
        Code::Digit6,
        Code::Digit7,
        Code::Digit8,
        Code::Digit9,
    ];
    const FUNCTION: [Code; 12] = [
        Code::F1,
        Code::F2,
        Code::F3,
        Code::F4,
        Code::F5,
        Code::F6,
        Code::F7,
        Code::F8,
        Code::F9,
        Code::F10,
        Code::F11,
        Code::F12,
    ];
    Some(match key {
        KeyCode::Char(c @ 'a'..='z') => LETTERS[(c as u8 - b'a') as usize],
        KeyCode::Char(c @ '0'..='9') => DIGITS[(c as u8 - b'0') as usize],
        KeyCode::Char(_) => return None,
        KeyCode::F(n @ 1..=12) => FUNCTION[n as usize - 1],
        KeyCode::F(_) => return None,
        KeyCode::Escape => Code::Escape,
        KeyCode::Enter => Code::Enter,
        KeyCode::Delete => Code::Delete,
        KeyCode::Backspace => Code::Backspace,
        KeyCode::Left => Code::ArrowLeft,
        KeyCode::Right => Code::ArrowRight,
        KeyCode::Up => Code::ArrowUp,
        KeyCode::Down => Code::ArrowDown,
        KeyCode::PageUp => Code::PageUp,
        KeyCode::PageDown => Code::PageDown,
        KeyCode::PrintScreen => Code::PrintScreen,
        KeyCode::Tab => Code::Tab,
        KeyCode::Space => Code::Space,
        KeyCode::Home => Code::Home,
        KeyCode::End => Code::End,
        KeyCode::Insert => Code::Insert,
    })
}

/// What a hotkey press asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Start a capture.
    Capture(CaptureMode),
    /// Cancel the open region overlay (Esc).
    CancelOverlay,
}

/// Keeps the hotkeys registered; dropping it unregisters them.
pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    /// Hotkey ids and what they trigger (read by the event handler).
    triggers: Arc<Mutex<Vec<(u32, Trigger)>>>,
    /// The capture hotkeys registered now.
    active: Vec<HotKey>,
    /// Labels of the successfully registered combinations.
    pub registered: Vec<String>,
    /// Combinations that could not be registered, with the reason
    /// (usually: already taken by another application).
    pub failed: Vec<(String, global_hotkey::Error)>,
    /// The temporary Esc hotkey is currently registered.
    escape_active: Cell<bool>,
}

impl Hotkeys {
    /// Registers (`true`) or unregisters Esc as a global hotkey. While the
    /// region overlay is open this cancels it even when the overlay could not
    /// get keyboard focus; afterwards Esc must work normally in other apps
    /// again. Returns whether Esc is registered now.
    pub fn set_escape(&self, active: bool) -> bool {
        if self.escape_active.get() == active {
            return active;
        }
        let hotkey = escape_hotkey();
        let result = if active {
            self.manager.register(hotkey)
        } else {
            self.manager.unregister(hotkey)
        };
        match result {
            Ok(()) => {
                self.escape_active.set(active);
                tracing::debug!(
                    "esc hotkey {}",
                    if active { "registered" } else { "unregistered" }
                );
            }
            Err(err) => tracing::warn!(
                "cannot {} esc hotkey: {err}",
                if active { "register" } else { "unregister" }
            ),
        }
        self.escape_active.get()
    }

    /// Replaces the capture hotkeys with `bindings` (the keymap's global
    /// bindings); `registered` and `failed` report the outcome.
    pub fn set_bindings(&mut self, bindings: &[Binding]) {
        for hotkey in self.active.drain(..) {
            if let Err(err) = self.manager.unregister(hotkey) {
                tracing::warn!("cannot unregister hotkey: {err}");
            }
        }
        self.registered.clear();
        self.failed.clear();
        // Esc is mapped up front but only registered (and thus delivered)
        // while the overlay is open, see `set_escape`.
        let mut triggers = vec![(escape_hotkey().id(), Trigger::CancelOverlay)];
        for binding in bindings {
            let Some((hotkey, mode)) = global_hotkey(binding.chord, binding.command) else {
                continue;
            };
            let label = binding.chord.label();
            match self.manager.register(hotkey) {
                Ok(()) => {
                    triggers.push((hotkey.id(), Trigger::Capture(mode)));
                    self.active.push(hotkey);
                    self.registered.push(label);
                }
                Err(err) => self.failed.push((label, err)),
            }
        }
        *self.triggers.lock().unwrap_or_else(|e| e.into_inner()) = triggers;
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        self.set_escape(false);
    }
}

/// Esc, registered only while the region overlay is open.
fn escape_hotkey() -> HotKey {
    HotKey::new(None, Code::Escape)
}

/// Registers the capture hotkeys of `bindings` (the keymap's global
/// bindings). `on_trigger` is called (on the UI thread on Windows) each
/// time one is pressed.
pub fn register(
    bindings: &[Binding],
    on_trigger: impl Fn(Trigger) + Send + Sync + 'static,
) -> Result<Hotkeys, global_hotkey::Error> {
    let manager = GlobalHotKeyManager::new()?;
    let triggers: Arc<Mutex<Vec<(u32, Trigger)>>> = Arc::default();
    let handler_triggers = triggers.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        // Releases are reported too; one capture per press.
        if event.state != HotKeyState::Pressed {
            return;
        }
        let trigger = {
            let triggers = handler_triggers.lock().unwrap_or_else(|e| e.into_inner());
            triggers
                .iter()
                .find(|(id, _)| *id == event.id)
                .map(|&(_, trigger)| trigger)
        };
        if let Some(trigger) = trigger {
            on_trigger(trigger);
        }
    }));
    let mut hotkeys = Hotkeys {
        manager,
        triggers,
        active: Vec::new(),
        registered: Vec::new(),
        failed: Vec::new(),
        escape_active: Cell::new(false),
    };
    hotkeys.set_bindings(bindings);
    Ok(hotkeys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap;

    #[test]
    fn every_global_binding_is_a_hotkey() {
        for binding in keymap::GLOBAL_BINDINGS {
            assert!(
                global_hotkey(binding.chord, binding.command).is_some(),
                "{}",
                binding.chord.label()
            );
        }
        let (hotkey, mode) =
            global_hotkey(keymap::GLOBAL_BINDINGS[1].chord, Command::CaptureScreen)
                .expect("hotkey");
        assert_eq!(
            hotkey,
            HotKey::new(Some(Modifiers::CONTROL), Code::PrintScreen)
        );
        assert_eq!(mode, CaptureMode::FullScreen);
    }

    #[test]
    fn user_chords_become_hotkeys() {
        let chord = Chord::new(KeyCode::Char('K'), true, true, false);
        let (hotkey, _) = global_hotkey(chord, Command::CaptureRegion).expect("hotkey");
        assert_eq!(
            hotkey,
            HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyK)
        );
        let f9 = Chord::new(KeyCode::F(9), false, false, false);
        assert_eq!(
            global_hotkey(f9, Command::CaptureWindow).expect("hotkey").0,
            HotKey::new(None, Code::F9)
        );
        let plain = Chord::new(KeyCode::Char('k'), false, false, false);
        assert!(
            global_hotkey(plain, Command::CaptureRegion).is_none(),
            "would take the key from every app"
        );
        assert!(
            global_hotkey(f9, Command::Save).is_none(),
            "not a capture command"
        );
    }
}
