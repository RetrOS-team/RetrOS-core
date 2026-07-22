//! Input state, polled rather than delivered as events (plans.md §3.2).
//!
//! Polling is what makes the API bind identically in Rust, Python and Lua: there is no
//! callback registration, no event queue ownership, just "is this key down right now".
//! Edge-triggered variants (`key_pressed`) are true only on the frame the state changed,
//! which is what the frame loop's `begin_frame` boundary maintains.

use std::collections::HashSet;

// Only the adapters that translate winit's types into ours need winit. Everything else
// in this module is plain data, so `rospm` can depend on the engine without a window
// stack behind it.
#[cfg(feature = "window")]
use winit::event::{ElementState, MouseButton};
#[cfg(feature = "window")]
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "left" | "0" => Some(Self::Left),
            "right" | "1" => Some(Self::Right),
            "middle" | "2" => Some(Self::Middle),
            _ => None,
        }
    }

    #[cfg(feature = "window")]
    fn from_winit(b: MouseButton) -> Option<Self> {
        match b {
            MouseButton::Left => Some(Self::Left),
            MouseButton::Right => Some(Self::Right),
            MouseButton::Middle => Some(Self::Middle),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct InputState {
    down: HashSet<&'static str>,
    pressed: HashSet<&'static str>,
    released: HashSet<&'static str>,
    /// Characters typed this frame, in order. Needed by any app with a text field; a
    /// key-name poll cannot express layout, shift or dead keys.
    text: String,
    mouse: (i32, i32),
    buttons_down: HashSet<Button>,
    buttons_pressed: HashSet<Button>,
    buttons_released: HashSet<Button>,
    wheel: f32,
}

impl InputState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear per-frame edges. Called once at the top of every frame, before events are
    /// drained into the state.
    pub fn begin_frame(&mut self) {
        self.pressed.clear();
        self.released.clear();
        self.buttons_pressed.clear();
        self.buttons_released.clear();
        self.text.clear();
        self.wheel = 0.0;
    }

    /// Drop all held state, e.g. when the host window loses focus, so keys do not stay
    /// stuck down while the user is away.
    pub fn clear_all(&mut self) {
        self.down.clear();
        self.buttons_down.clear();
        self.begin_frame();
    }

    #[cfg(feature = "window")]
    pub fn on_key(&mut self, physical: PhysicalKey, logical: &Key, state: ElementState, repeat: bool) {
        let Some(name) = key_name(physical, logical) else { return };
        match state {
            ElementState::Pressed => self.press_key(name, repeat),
            ElementState::Released => self.release_key(name),
        }
    }

    /// Record a press by canonical key name. Separate from `on_key` so the state machine
    /// is testable, and reachable, without winit.
    pub fn press_key(&mut self, name: &'static str, repeat: bool) {
        // Auto-repeat must not re-fire the edge trigger.
        if self.down.insert(name) && !repeat {
            self.pressed.insert(name);
        }
    }

    pub fn release_key(&mut self, name: &'static str) {
        self.down.remove(name);
        self.released.insert(name);
    }

    pub fn on_text(&mut self, text: &str) {
        for c in text.chars() {
            // Filter control characters; newline and tab arrive as named keys instead.
            if !c.is_control() {
                self.text.push(c);
            }
        }
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        self.mouse = (x, y);
    }

    #[cfg(feature = "window")]
    pub fn on_mouse_button(&mut self, button: MouseButton, state: ElementState) {
        let Some(b) = Button::from_winit(button) else { return };
        match state {
            ElementState::Pressed => self.press_button(b),
            ElementState::Released => self.release_button(b),
        }
    }

    pub fn press_button(&mut self, b: Button) {
        if self.buttons_down.insert(b) {
            self.buttons_pressed.insert(b);
        }
    }

    pub fn release_button(&mut self, b: Button) {
        self.buttons_down.remove(&b);
        self.buttons_released.insert(b);
    }

    pub fn on_wheel(&mut self, delta: f32) {
        self.wheel += delta;
    }

    pub fn key_down(&self, key: &str) -> bool {
        canonical(key).is_some_and(|k| self.down.contains(k))
    }

    pub fn key_pressed(&self, key: &str) -> bool {
        canonical(key).is_some_and(|k| self.pressed.contains(k))
    }

    pub fn key_released(&self, key: &str) -> bool {
        canonical(key).is_some_and(|k| self.released.contains(k))
    }

    pub fn text_input(&self) -> &str {
        &self.text
    }

    pub fn mouse_pos(&self) -> (i32, i32) {
        self.mouse
    }

    pub fn mouse_button_down(&self, b: Button) -> bool {
        self.buttons_down.contains(&b)
    }

    pub fn mouse_button_pressed(&self, b: Button) -> bool {
        self.buttons_pressed.contains(&b)
    }

    pub fn mouse_button_released(&self, b: Button) -> bool {
        self.buttons_released.contains(&b)
    }

    pub fn wheel(&self) -> f32 {
        self.wheel
    }
}

/// Normalize a caller-supplied key name to the canonical spelling used internally.
///
/// Apps write `key_down("escape")`, `"Escape"` or `"ESC"` and all mean the same thing;
/// being strict here would just make the three SDKs feel subtly different.
fn canonical(key: &str) -> Option<&'static str> {
    let lower = key.to_ascii_lowercase();
    let name: &str = match lower.as_str() {
        "esc" => "escape",
        "return" => "enter",
        "control" => "ctrl",
        "del" => "delete",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" | "pagedown" => "pagedown",
        other => other,
    };
    KEY_NAMES.iter().copied().find(|k| *k == name)
}

/// Every key name the API recognises. Interning them as `&'static str` keeps the hot
/// polling path allocation-free.
pub const KEY_NAMES: &[&str] = &[
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "f1",
    "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "escape", "enter", "tab",
    "space", "backspace", "delete", "insert", "home", "end", "pageup", "pagedown", "left",
    "right", "up", "down", "shift", "ctrl", "alt", "super", "capslock", "minus", "equals",
    "leftbracket", "rightbracket", "backslash", "semicolon", "apostrophe", "grave", "comma",
    "period", "slash",
];

#[cfg(feature = "window")]
fn key_name(physical: PhysicalKey, logical: &Key) -> Option<&'static str> {
    if let PhysicalKey::Code(code) = physical {
        if let Some(name) = from_key_code(code) {
            return Some(name);
        }
    }
    // Fall back to the logical key for layouts whose physical code we do not map.
    match logical {
        Key::Named(NamedKey::Escape) => Some("escape"),
        Key::Named(NamedKey::Enter) => Some("enter"),
        Key::Named(NamedKey::Tab) => Some("tab"),
        Key::Named(NamedKey::Space) => Some("space"),
        Key::Named(NamedKey::Backspace) => Some("backspace"),
        Key::Named(NamedKey::Delete) => Some("delete"),
        Key::Named(NamedKey::ArrowLeft) => Some("left"),
        Key::Named(NamedKey::ArrowRight) => Some("right"),
        Key::Named(NamedKey::ArrowUp) => Some("up"),
        Key::Named(NamedKey::ArrowDown) => Some("down"),
        Key::Named(NamedKey::Shift) => Some("shift"),
        Key::Named(NamedKey::Control) => Some("ctrl"),
        Key::Named(NamedKey::Alt) => Some("alt"),
        _ => None,
    }
}

#[cfg(feature = "window")]
fn from_key_code(code: KeyCode) -> Option<&'static str> {
    use KeyCode::*;
    Some(match code {
        KeyA => "a",
        KeyB => "b",
        KeyC => "c",
        KeyD => "d",
        KeyE => "e",
        KeyF => "f",
        KeyG => "g",
        KeyH => "h",
        KeyI => "i",
        KeyJ => "j",
        KeyK => "k",
        KeyL => "l",
        KeyM => "m",
        KeyN => "n",
        KeyO => "o",
        KeyP => "p",
        KeyQ => "q",
        KeyR => "r",
        KeyS => "s",
        KeyT => "t",
        KeyU => "u",
        KeyV => "v",
        KeyW => "w",
        KeyX => "x",
        KeyY => "y",
        KeyZ => "z",
        Digit0 | Numpad0 => "0",
        Digit1 | Numpad1 => "1",
        Digit2 | Numpad2 => "2",
        Digit3 | Numpad3 => "3",
        Digit4 | Numpad4 => "4",
        Digit5 | Numpad5 => "5",
        Digit6 | Numpad6 => "6",
        Digit7 | Numpad7 => "7",
        Digit8 | Numpad8 => "8",
        Digit9 | Numpad9 => "9",
        F1 => "f1",
        F2 => "f2",
        F3 => "f3",
        F4 => "f4",
        F5 => "f5",
        F6 => "f6",
        F7 => "f7",
        F8 => "f8",
        F9 => "f9",
        F10 => "f10",
        F11 => "f11",
        F12 => "f12",
        Escape => "escape",
        Enter | NumpadEnter => "enter",
        Tab => "tab",
        Space => "space",
        Backspace => "backspace",
        Delete => "delete",
        Insert => "insert",
        Home => "home",
        End => "end",
        PageUp => "pageup",
        PageDown => "pagedown",
        ArrowLeft => "left",
        ArrowRight => "right",
        ArrowUp => "up",
        ArrowDown => "down",
        ShiftLeft | ShiftRight => "shift",
        ControlLeft | ControlRight => "ctrl",
        AltLeft | AltRight => "alt",
        SuperLeft | SuperRight => "super",
        CapsLock => "capslock",
        Minus | NumpadSubtract => "minus",
        Equal | NumpadEqual => "equals",
        BracketLeft => "leftbracket",
        BracketRight => "rightbracket",
        Backslash => "backslash",
        Semicolon => "semicolon",
        Quote => "apostrophe",
        Backquote => "grave",
        Comma | NumpadComma => "comma",
        Period | NumpadDecimal => "period",
        Slash | NumpadDivide => "slash",
        _ => return None,
    })
}

#[cfg(all(test, feature = "window"))]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    fn press(input: &mut InputState, code: KeyCode, repeat: bool) {
        input.on_key(
            PhysicalKey::Code(code),
            &Key::Character(SmolStr::new_static("x")),
            ElementState::Pressed,
            repeat,
        );
    }

    fn release(input: &mut InputState, code: KeyCode) {
        input.on_key(
            PhysicalKey::Code(code),
            &Key::Character(SmolStr::new_static("x")),
            ElementState::Released,
            false,
        );
    }

    #[test]
    fn pressed_is_true_only_on_the_first_frame() {
        let mut i = InputState::new();
        i.begin_frame();
        press(&mut i, KeyCode::KeyA, false);
        assert!(i.key_down("a") && i.key_pressed("a"));

        i.begin_frame();
        assert!(i.key_down("a"), "still held");
        assert!(!i.key_pressed("a"), "edge must not repeat");
    }

    #[test]
    fn auto_repeat_does_not_retrigger_the_edge() {
        let mut i = InputState::new();
        i.begin_frame();
        press(&mut i, KeyCode::KeyA, false);
        i.begin_frame();
        release(&mut i, KeyCode::KeyA);
        press(&mut i, KeyCode::KeyA, true);
        assert!(i.key_down("a"));
        assert!(!i.key_pressed("a"));
    }

    #[test]
    fn key_names_are_accepted_in_any_common_spelling() {
        let mut i = InputState::new();
        i.begin_frame();
        press(&mut i, KeyCode::Escape, false);
        assert!(i.key_down("escape"));
        assert!(i.key_down("Escape"));
        assert!(i.key_down("ESC"));
        assert!(!i.key_down("not-a-key"));
    }

    #[test]
    fn releasing_clears_down_and_sets_the_release_edge() {
        let mut i = InputState::new();
        i.begin_frame();
        press(&mut i, KeyCode::KeyA, false);
        i.begin_frame();
        release(&mut i, KeyCode::KeyA);
        assert!(!i.key_down("a"));
        assert!(i.key_released("a"));
    }

    #[test]
    fn text_input_collects_typed_characters_and_skips_controls() {
        let mut i = InputState::new();
        i.begin_frame();
        i.on_text("hi");
        i.on_text("\u{1b}");
        assert_eq!(i.text_input(), "hi");
        i.begin_frame();
        assert_eq!(i.text_input(), "");
    }

    #[test]
    fn losing_focus_unsticks_held_keys() {
        let mut i = InputState::new();
        i.begin_frame();
        press(&mut i, KeyCode::KeyA, false);
        i.on_mouse_button(MouseButton::Left, ElementState::Pressed);
        i.clear_all();
        assert!(!i.key_down("a"));
        assert!(!i.mouse_button_down(Button::Left));
    }

    #[test]
    fn mouse_buttons_have_the_same_edge_semantics_as_keys() {
        let mut i = InputState::new();
        i.begin_frame();
        i.on_mouse_button(MouseButton::Left, ElementState::Pressed);
        assert!(i.mouse_button_down(Button::Left));
        assert!(i.mouse_button_pressed(Button::Left));
        i.begin_frame();
        assert!(i.mouse_button_down(Button::Left));
        assert!(!i.mouse_button_pressed(Button::Left));
    }
}
