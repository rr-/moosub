//! Egui's key events as the keymap's key tokens (`j`, `<esc>`, `<c-r>`,
//! `<a-s-x>`), for
//! [`input::dispatch_key`](moosub_core::input::dispatch_key).
//!
//! Qt hands one event with the key, its text and the modifiers; egui
//! hands a [`Event::Key`] for every key and, for a key that types, an
//! [`Event::Text`] after it. So the named keys (arrows, `<esc>`, `<tab>`
//! and the like) and the Ctrl and Alt chords come from the key events,
//! and plain typed characters from the text events, which already have
//! the layout and Shift applied. Text is dropped while exactly one of
//! Ctrl and Alt is held, as its chord was sent from the key event; with
//! both it is `AltGr`'s text on European layouts and is typed.
//!
//! [`take_keys`] takes every key and text event out of a frame's input
//! before egui sees it, so no egui widget reacts to a key (all keys go
//! through the editor, as Qt's window-wide event filter sent them); IME
//! events stay for the field editor and the command line. The app turns
//! egui's clipboard shortcuts off, so Ctrl+C, X and V arrive as keys too.
//!
//! Differences from Python: tokens are built in a small inline buffer,
//! not a string, so a key press allocates nothing; Ctrl with a digit or
//! punctuation is `<c-1>`, `<c-,>` from egui's key, as Qt's key code gave.
//! Qt's table named Space, `-` and `/` the same whatever the modifiers
//! (`" "`, `"-"`, `"/"`); here a Ctrl or Alt chord on them is one like
//! any other (`<c-space>`, `<a-space>`, `<c-->`, `<c-/>`). Alt+Shift on a
//! digit or punctuation names the unshifted key (`<a-s-3>`), where Qt
//! named the shifted character (`<a-s-#>`): egui's key event has no
//! layout's shifted text.

use std::fmt;
use std::ops::Deref;

use eframe::egui::{Event, Key, Modifiers};
use moosub_core::cmd::Registry;
use moosub_core::input::dispatch_key;
use moosub_core::session::Core;

/// One key token, at most 16 bytes, held inline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyToken {
    bytes: [u8; 16],
    len: u8,
}

impl KeyToken {
    /// `parts` joined; `None` if longer than the buffer.
    fn join(parts: &[&str]) -> Option<Self> {
        let mut token = Self {
            bytes: [0; 16],
            len: 0,
        };
        for part in parts {
            let start = usize::from(token.len);
            let end = start + part.len();
            token
                .bytes
                .get_mut(start..end)?
                .copy_from_slice(part.as_bytes());
            token.len = u8::try_from(end).ok()?;
        }
        Some(token)
    }
}

impl Deref for KeyToken {
    type Target = str;

    fn deref(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).expect("built from whole &strs")
    }
}

impl fmt::Debug for KeyToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// The token of a pressed key, if the key event carries one: a named key
/// or a Ctrl or Alt chord. Keys that type plain characters give `None`;
/// their [`text_token`] follows.
pub(crate) fn key_token(key: Key, modifiers: Modifiers) -> Option<KeyToken> {
    let Modifiers {
        ctrl, alt, shift, ..
    } = modifiers;
    let fixed = match key {
        Key::ArrowLeft if ctrl || alt => "<a-b>",
        Key::ArrowRight if ctrl || alt => "<a-f>",
        Key::ArrowUp if alt => "<a-up>",
        Key::ArrowDown if alt => "<a-down>",
        Key::Enter if ctrl && shift => "<c-s-enter>",
        Key::Enter if ctrl => "<c-enter>",
        Key::Enter if alt => "<a-enter>",
        _ => named(key, shift).unwrap_or(""),
    };
    if !fixed.is_empty() {
        return KeyToken::join(&[fixed]);
    }
    let symbol = chord_symbol(key)?;
    if ctrl {
        return KeyToken::join(&["<c-", &symbol.to_ascii_lowercase(), ">"]);
    }
    if alt {
        let prefix = if shift { "<a-s-" } else { "<a-" };
        return KeyToken::join(&[prefix, &symbol.to_ascii_lowercase(), ">"]);
    }
    None
}

/// The keys with a name of their own, whatever the modifiers (Qt's
/// `special` table); Space and the punctuation it lists type text here.
fn named(key: Key, shift: bool) -> Option<&'static str> {
    Some(match key {
        Key::ArrowLeft => "<left>",
        Key::ArrowRight => "<right>",
        Key::ArrowUp => "<up>",
        Key::ArrowDown => "<down>",
        Key::Home => "<home>",
        Key::End => "<end>",
        Key::PageUp => "<pageup>",
        Key::PageDown => "<pagedown>",
        Key::Backspace => "<backspace>",
        Key::Delete => "<delete>",
        // Shift+Tab: Qt names it a key of its own
        Key::Tab if shift => "<s-tab>",
        Key::Tab => "<tab>",
        Key::Enter => "<enter>",
        Key::Escape => "<esc>",
        Key::F1 => "<f1>",
        Key::F2 => "<f2>",
        Key::F3 => "<f3>",
        Key::F4 => "<f4>",
        Key::F5 => "<f5>",
        Key::F6 => "<f6>",
        Key::F7 => "<f7>",
        Key::F8 => "<f8>",
        Key::F9 => "<f9>",
        Key::F10 => "<f10>",
        Key::F11 => "<f11>",
        Key::F12 => "<f12>",
        _ => return None,
    })
}

/// What a Ctrl or Alt chord names the key by: its letter, digit or
/// punctuation, as the Latin layout prints it.
fn chord_symbol(key: Key) -> Option<&'static str> {
    match key {
        // egui's minus is U+2212 for display
        Key::Minus => Some("-"),
        Key::Quote => Some("'"),
        Key::Space => Some("space"),
        _ => {
            let symbol = key.symbol_or_name();
            (symbol.len() == 1 && symbol.as_bytes()[0].is_ascii_graphic()).then_some(symbol)
        }
    }
}

/// The token typed text gives: one character, `<` spelled `<lt>`; `None`
/// for longer text (pasted by the platform; dropped, as an input method's
/// text arrives as [`Event::Ime`], which `editors::ime` takes) or while a
/// Ctrl or Alt chord holds the key.
pub(crate) fn text_token(text: &str, modifiers: Modifiers) -> Option<KeyToken> {
    if modifiers.ctrl != modifiers.alt {
        return None;
    }
    let mut chars = text.chars();
    let (Some(only), None) = (chars.next(), chars.next()) else {
        return None;
    };
    if only == '<' {
        return KeyToken::join(&["<lt>"]);
    }
    KeyToken::join(&[text])
}

/// Takes the key and text events out of `events`, feeding each token in
/// order; every other event (pointer, IME, focus) stays. Text events
/// carry no modifiers: a text event is judged by those of the key event
/// before it, kept in `held` from frame to frame.
pub(crate) fn take_keys(
    events: &mut Vec<Event>,
    held: &mut Modifiers,
    mut feed: impl FnMut(KeyToken),
) {
    events.retain(|event| match event {
        Event::Key {
            key,
            pressed,
            modifiers,
            ..
        } => {
            *held = *modifiers;
            if let Some(token) = key_token(*key, *modifiers).filter(|_| *pressed) {
                feed(token);
            }
            false
        }
        Event::Text(text) => {
            if let Some(token) = text_token(text, *held) {
                feed(token);
            }
            false
        }
        _ => true,
    });
}

/// Feeds one key token to the editor, flashing the error of a command
/// that fails, as Python's key handler did.
pub(crate) fn press(core: &mut Core, registry: &Registry, key: &str) {
    if let Err(error) = dispatch_key(core, registry, key) {
        core.editor.flash(error.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Modifiers = Modifiers::CTRL;
    const ALT: Modifiers = Modifiers::ALT;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const NONE: Modifiers = Modifiers::NONE;

    fn key(key: Key, modifiers: Modifiers) -> Option<String> {
        key_token(key, modifiers).map(|token| token.to_string())
    }

    #[test]
    fn named_keys() {
        for (k, expected) in [
            (Key::ArrowLeft, "<left>"),
            (Key::ArrowRight, "<right>"),
            (Key::ArrowUp, "<up>"),
            (Key::ArrowDown, "<down>"),
            (Key::Home, "<home>"),
            (Key::End, "<end>"),
            (Key::PageUp, "<pageup>"),
            (Key::PageDown, "<pagedown>"),
            (Key::Backspace, "<backspace>"),
            (Key::Delete, "<delete>"),
            (Key::Tab, "<tab>"),
            (Key::Enter, "<enter>"),
            (Key::Escape, "<esc>"),
            (Key::F1, "<f1>"),
            (Key::F11, "<f11>"),
            (Key::F12, "<f12>"),
        ] {
            assert_eq!(key(k, NONE).as_deref(), Some(expected), "{k:?}");
        }
    }

    #[test]
    fn chords_with_their_own_names() {
        for (k, modifiers, expected) in [
            (Key::ArrowLeft, CTRL, "<a-b>"),
            (Key::ArrowLeft, ALT, "<a-b>"),
            (Key::ArrowRight, CTRL, "<a-f>"),
            (Key::ArrowRight, ALT, "<a-f>"),
            (Key::ArrowUp, ALT, "<a-up>"),
            (Key::ArrowDown, ALT, "<a-down>"),
            (Key::Enter, CTRL, "<c-enter>"),
            (Key::Enter, CTRL | SHIFT, "<c-s-enter>"),
            (Key::Enter, ALT, "<a-enter>"),
            (Key::Tab, SHIFT, "<s-tab>"),
            // the named keys ignore other modifiers, as Qt's table did
            (Key::ArrowUp, CTRL, "<up>"),
            (Key::Home, SHIFT, "<home>"),
            (Key::Escape, ALT, "<esc>"),
        ] {
            assert_eq!(key(k, modifiers).as_deref(), Some(expected), "{k:?}");
        }
    }

    #[test]
    fn ctrl_chords() {
        for (k, modifiers, expected) in [
            (Key::R, CTRL, "<c-r>"),
            (Key::R, CTRL | SHIFT, "<c-r>"),
            (Key::V, CTRL, "<c-v>"),
            (Key::Comma, CTRL, "<c-,>"),
            (Key::Period, CTRL, "<c-.>"),
            (Key::Minus, CTRL, "<c-->"),
            (Key::Equals, CTRL, "<c-=>"),
            (Key::Plus, CTRL | SHIFT, "<c-+>"),
            (Key::Num0, CTRL, "<c-0>"),
            (Key::Num1, CTRL, "<c-1>"),
            (Key::OpenBracket, CTRL, "<c-[>"),
        ] {
            assert_eq!(key(k, modifiers).as_deref(), Some(expected), "{k:?}");
        }
    }

    #[test]
    fn alt_chords() {
        assert_eq!(key(Key::X, ALT).as_deref(), Some("<a-x>"));
        assert_eq!(key(Key::X, ALT | SHIFT).as_deref(), Some("<a-s-x>"));
        assert_eq!(key(Key::Num3, ALT).as_deref(), Some("<a-3>"));
    }

    #[test]
    fn typing_keys_wait_for_their_text() {
        for k in [Key::J, Key::Colon, Key::Slash, Key::Space, Key::Num0] {
            assert_eq!(key(k, NONE), None, "{k:?}");
            assert_eq!(key(k, SHIFT), None, "{k:?}");
        }
    }

    #[test]
    fn text_is_typed_as_is() {
        for (text, expected) in [
            ("j", "j"),
            ("J", "J"),
            (" ", " "),
            (":", ":"),
            ("/", "/"),
            ("-", "-"),
            ("<", "<lt>"),
            ("あ", "あ"),
        ] {
            let token = text_token(text, NONE).map(|token| token.to_string());
            assert_eq!(token.as_deref(), Some(expected), "{text:?}");
        }
    }

    #[test]
    fn text_of_more_than_one_character_or_of_a_chord_is_not_typed() {
        assert_eq!(text_token("", NONE), None);
        assert_eq!(text_token("日本", NONE), None);
        assert_eq!(text_token("x", ALT), None);
        assert_eq!(text_token("x", CTRL), None);
        // AltGr
        assert!(text_token("@", CTRL | ALT).is_some());
    }

    #[test]
    fn take_keys_feeds_tokens_in_order_and_keeps_other_events() {
        let press = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut events = vec![
            press(Key::J, NONE),
            Event::Text("j".into()),
            Event::WindowFocused(true),
            press(Key::Escape, NONE),
            Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: NONE,
            },
            press(Key::R, CTRL),
            press(Key::X, ALT),
            // Alt's text is dropped: its chord came from the key
            Event::Text("x".into()),
            press(Key::Comma, SHIFT),
            Event::Text("<".into()),
        ];
        let mut fed = Vec::new();
        let mut held = NONE;
        take_keys(&mut events, &mut held, |token| {
            fed.push(token.to_string());
        });
        assert_eq!(fed, ["j", "<esc>", "<c-r>", "<a-x>", "<lt>"]);
        assert_eq!(events, [Event::WindowFocused(true)]);
    }
}
