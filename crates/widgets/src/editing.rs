//! What every editable text widget has in common — **written once**.
//!
//! `KOMPONEN.md` lists four widgets that edit text: `text_field`, `text_area`,
//! `combo_box`, and later `code_editor`. A second editing engine per widget is
//! the classic way that caret handling in one of them quietly starts behaving
//! differently from the others, so the rules live in exactly two places and
//! nowhere else:
//!
//! | Layer | Where | What it owns |
//! |---|---|---|
//! | Unicode & document | [`silka_text::edit`] | graphemes (UAX #29), words, selection, undo/redo, IME preedit |
//! | Keyboard → document | **this module** | which key means which document operation |
//! | Geometry & pixels | each widget | caret rectangles, scrolling, colours, line numbers |
//!
//! So [`handle_key`] is the shared half of the keymap: everything that means
//! the same thing in a one-line field and in a multi-line editor. What each
//! widget keeps for itself is precisely what genuinely differs — ↑/↓ (ends of
//! the line vs. the line above and below, with a goal column), Enter (submit
//! vs. a new line), and Tab (focus navigation vs. an indent).

use silka_core::clipboard;
use silka_core::input::{KeyCode, KeyEvent, Modifiers, NamedKey};
use silka_text::{Movement, TextEdit};

use std::rc::Rc;

// ---------------------------------------------------------------------------
// Text-carrying callback
// ---------------------------------------------------------------------------

/// An action that receives the **field's contents** — the shape of
/// `on_change`/`on_submit`.
///
/// [`silka_core::Callback`] deliberately carries no argument (it serves
/// `on_press`); a text field needs one, and exactly one: its text. The
/// characteristics are the same — cheap `Clone` via [`Rc`], and `PartialEq` by
/// identity because closures are rebuilt on every rebuild.
/// ```
/// use std::cell::RefCell;
/// use std::rc::Rc;
///
/// use silka_widgets::TextCallback;
///
/// let seen = Rc::new(RefCell::new(String::new()));
/// let sink = seen.clone();
/// let on_change = TextCallback::new(move |text| *sink.borrow_mut() = text.to_string());
///
/// // The argument is the field's whole contents, so the caller never has to
/// // reconstruct it from keystrokes.
/// on_change.call("hello");
/// assert_eq!(&*seen.borrow(), "hello");
///
/// // Equal only to itself: closures are rebuilt on every rebuild, so
/// // identity is the only comparison that means anything.
/// assert_eq!(on_change.clone(), on_change);
/// assert_ne!(on_change, TextCallback::new(|_| {}));
/// ```
#[derive(Clone)]
pub struct TextCallback(Rc<dyn Fn(&str)>);

impl TextCallback {
    /// Wrap a closure.
    pub fn new(f: impl Fn(&str) + 'static) -> Self {
        Self(Rc::new(f))
    }

    /// Run it with the field's contents.
    pub fn call(&self, text: &str) {
        (self.0)(text)
    }
}

impl PartialEq for TextCallback {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl core::fmt::Debug for TextCallback {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TextCallback")
    }
}

// ---------------------------------------------------------------------------
// The shared keymap
// ---------------------------------------------------------------------------

/// What the widget currently permits.
///
/// Only one flag, and on purpose: a read-only or disabled field still moves its
/// caret, still selects, and is still copied from — what it refuses is
/// **changing the document**.
/// ```
/// use silka_widgets::EditCaps;
///
/// // One flag, and deliberately only one: a read-only field still moves its
/// // caret, still selects, and is still copied from.
/// assert!(EditCaps::EDITABLE.editable);
/// assert!(!EditCaps::READ_ONLY.editable);
/// assert_eq!(EditCaps::new(true), EditCaps::EDITABLE);
///
/// // Which is why "can I select here?" is never asked of this type — the
/// // answer is always yes.
/// assert_eq!(EditCaps::new(false), EditCaps::READ_ONLY);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditCaps {
    /// The document may be changed (not disabled, not read-only).
    pub editable: bool,
}

impl EditCaps {
    /// A field that can be typed into.
    pub const EDITABLE: Self = Self { editable: true };
    /// A field that can be read and selected, but not changed.
    pub const READ_ONLY: Self = Self { editable: false };

    /// Editable when `editable`.
    pub const fn new(editable: bool) -> Self {
        Self { editable }
    }
}

/// Apply the **shared** part of the text keymap to `edit`.
///
/// Returns `true` when the key belonged to text editing and has been served —
/// the caller then stops the event from bubbling. `false` means "not mine":
/// either the widget itself handles the key (↑/↓, Enter, Tab), or nobody does
/// and it must be allowed to bubble.
///
/// What is served here:
///
/// | Key | Meaning |
/// |---|---|
/// | ←/→ | one grapheme cluster (UAX #29) |
/// | ⌥←/⌥→ | one word |
/// | ⌘←/⌘→, Home/End | the ends of the line |
/// | ⇧ + any of the above | extend the selection from the anchor |
/// | Backspace/Delete (+⌥/⌘) | delete one grapheme, or one word |
/// | Space, any character | insert (the platform's text, dead keys included) |
/// | ⌘A | select everything |
/// | ⌘Z / ⇧⌘Z | undo / redo |
///
/// What is deliberately **not** served: ⌘C/⌘X/⌘V, which are the business of
/// [`handle_clipboard`], and Esc/Tab, which belong to overlays and focus
/// navigation.
///
/// ```
/// use silka_core::input::{KeyCode, KeyEvent, Modifiers, NamedKey};
/// use silka_text::TextEdit;
/// use silka_widgets::editing::{handle_key, EditCaps};
/// use std::time::Duration;
///
/// let mut edit = TextEdit::new("good earth");
/// let key = KeyEvent::pressed(KeyCode::Named(NamedKey::Home), Duration::ZERO);
/// assert!(handle_key(&mut edit, &key, EditCaps::EDITABLE));
/// assert_eq!(edit.selection().focus, 0);
///
/// // Tab is not text editing: it belongs to focus navigation.
/// let tab = KeyEvent::pressed(KeyCode::Named(NamedKey::Tab), Duration::ZERO);
/// assert!(!handle_key(&mut edit, &tab, EditCaps::EDITABLE));
/// ```
pub fn handle_key(edit: &mut TextEdit, key: &KeyEvent, caps: EditCaps) -> bool {
    let m = key.modifiers;
    let shift = m.contains(Modifiers::SHIFT);
    let cmd = m.contains(Modifiers::COMMAND);
    let alt = m.contains(Modifiers::ALT);
    let can_edit = caps.editable;

    match &key.code {
        KeyCode::Named(n) => match n {
            NamedKey::ArrowLeft => {
                let motion = if cmd {
                    Movement::LineStart
                } else if alt {
                    Movement::PrevWord
                } else {
                    Movement::Prev
                };
                edit.move_caret(motion, shift);
                true
            }
            NamedKey::ArrowRight => {
                let motion = if cmd {
                    Movement::LineEnd
                } else if alt {
                    Movement::NextWord
                } else {
                    Movement::Next
                };
                edit.move_caret(motion, shift);
                true
            }
            NamedKey::Home => {
                edit.move_caret(Movement::LineStart, shift);
                true
            }
            NamedKey::End => {
                edit.move_caret(Movement::LineEnd, shift);
                true
            }
            NamedKey::Backspace if can_edit => {
                if alt || cmd {
                    edit.delete_word_backward();
                } else {
                    edit.delete_backward();
                }
                true
            }
            NamedKey::Delete if can_edit => {
                if alt || cmd {
                    edit.delete_word_forward();
                } else {
                    edit.delete_forward();
                }
                true
            }
            NamedKey::Space if can_edit && !cmd => {
                edit.insert(key.text.as_deref().unwrap_or(" "));
                true
            }
            _ => false,
        },

        KeyCode::Character(c) if cmd => match c.to_ascii_lowercase() {
            'a' => {
                edit.select_all();
                true
            }
            'z' if can_edit => {
                if shift {
                    edit.redo();
                } else {
                    edit.undo();
                }
                true
            }
            // ⌘C/⌘X/⌘V: see `handle_clipboard`.
            _ => false,
        },

        KeyCode::Character(c) if can_edit && !m.contains(Modifiers::CONTROL) => {
            // Text from the platform has already been through the keyboard
            // layout and dead keys; `c` is only a fallback for synthetic events
            // (tests).
            let text = key.text.clone().unwrap_or_else(|| c.to_string());
            edit.insert(&text);
            true
        }

        _ => false,
    }
}

/// Copy, cut and paste (⌘C/⌘X/⌘V) for `edit`.
///
/// Returns `true` when the key was served. Copying with nothing selected is not:
/// the key bubbles, so a list around the field can copy its row.
///
/// `secret` is for a field that hides its text. It can be pasted into, but
/// nothing leaves it. `accept` drops the characters the field does not take. In
/// a field of one line, a line break becomes a space.
///
/// ```
/// use silka_core::input::{KeyCode, KeyEvent, Modifiers};
/// use silka_text::TextEdit;
/// use silka_widgets::editing::{handle_clipboard, EditCaps};
/// use std::time::Duration;
///
/// let press = |c| {
///     KeyEvent::pressed(KeyCode::Character(c), Duration::ZERO).modifiers(Modifiers::COMMAND)
/// };
/// let mut from = TextEdit::new("silk");
/// from.select_all();
/// assert!(handle_clipboard(&mut from, &press('x'), EditCaps::EDITABLE, false, |_| true));
/// assert_eq!(from.text(), "");
///
/// let mut to = TextEdit::new("");
/// assert!(handle_clipboard(&mut to, &press('v'), EditCaps::EDITABLE, false, |_| true));
/// assert_eq!(to.text(), "silk");
/// ```
pub fn handle_clipboard(
    edit: &mut TextEdit,
    key: &KeyEvent,
    caps: EditCaps,
    secret: bool,
    accept: impl Fn(char) -> bool,
) -> bool {
    let KeyCode::Character(c) = key.code else {
        return false;
    };
    if key.modifiers != Modifiers::COMMAND {
        return false;
    }
    match c.to_ascii_lowercase() {
        c @ ('c' | 'x') => {
            let cut = c == 'x';
            let range = edit.selection().range();
            if secret || range.is_empty() || (cut && !caps.editable) {
                return false;
            }
            // Not removed when it could not be copied.
            if clipboard::write_text(&edit.text()[range]) && cut {
                edit.delete_backward();
            }
            true
        }
        'v' if caps.editable => {
            let Some(text) = clipboard::read_text() else {
                return true;
            };
            let mut text = text.replace("\r\n", "\n");
            if !edit.is_multiline() {
                text = text
                    .trim_end_matches(['\n', '\r'])
                    .replace(['\n', '\r'], " ");
            }
            text.retain(accept);
            // Nothing usable must not remove what is selected.
            if !text.is_empty() {
                edit.insert(&text);
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_text::Selection;
    use std::time::Duration;

    fn button(code: KeyCode, modifiers: Modifiers) -> KeyEvent {
        KeyEvent::pressed(code, Duration::ZERO).modifiers(modifiers)
    }

    fn named(n: NamedKey, modifiers: Modifiers) -> KeyEvent {
        button(KeyCode::Named(n), modifiers)
    }

    #[test]
    fn arrows_move_per_grapheme_and_per_word() {
        let mut e = TextEdit::new("four two");
        e.set_selection(Selection::caret(8));
        assert!(handle_key(
            &mut e,
            &named(NamedKey::ArrowLeft, Modifiers::NONE),
            EditCaps::EDITABLE
        ));
        assert_eq!(e.selection(), Selection::caret(7));
        handle_key(
            &mut e,
            &named(NamedKey::ArrowLeft, Modifiers::ALT),
            EditCaps::EDITABLE,
        );
        assert_eq!(e.selection(), Selection::caret(5));
    }

    #[test]
    fn shift_extends_the_selection_instead_of_moving_the_anchor() {
        let mut e = TextEdit::new("four two");
        e.set_selection(Selection::caret(4));
        handle_key(
            &mut e,
            &named(NamedKey::End, Modifiers::SHIFT),
            EditCaps::EDITABLE,
        );
        assert_eq!(e.selection(), Selection::new(4, 8));
    }

    #[test]
    fn read_only_field_may_move_the_caret_but_not_change() {
        let mut e = TextEdit::new("unchanged");
        assert!(handle_key(
            &mut e,
            &named(NamedKey::Home, Modifiers::NONE),
            EditCaps::READ_ONLY
        ));
        assert_eq!(e.selection(), Selection::caret(0));

        for k in [
            named(NamedKey::Backspace, Modifiers::NONE),
            named(NamedKey::Delete, Modifiers::NONE),
            named(NamedKey::Space, Modifiers::NONE),
            button(KeyCode::Character('x'), Modifiers::NONE),
        ] {
            assert!(
                !handle_key(&mut e, &k, EditCaps::READ_ONLY),
                "{:?} must not be swallowed by a read-only field",
                k.code
            );
        }
        assert_eq!(e.text(), "unchanged");
    }

    #[test]
    fn undo_and_select_all_through_command() {
        let mut e = TextEdit::new("");
        handle_key(
            &mut e,
            &button(KeyCode::Character('a'), Modifiers::NONE),
            EditCaps::EDITABLE,
        );
        assert_eq!(e.text(), "a");
        assert!(handle_key(
            &mut e,
            &button(KeyCode::Character('z'), Modifiers::COMMAND),
            EditCaps::EDITABLE
        ));
        assert_eq!(e.text(), "");
        assert!(handle_key(
            &mut e,
            &button(KeyCode::Character('a'), Modifiers::COMMAND),
            EditCaps::EDITABLE
        ));
    }

    fn command(c: char) -> KeyEvent {
        button(KeyCode::Character(c), Modifiers::COMMAND)
    }

    #[test]
    fn a_secret_and_a_read_only_text_keep_what_they_have() {
        clipboard::write_text("before");
        let mut e = TextEdit::new("password");
        e.select_all();
        for c in ['c', 'x'] {
            assert!(!handle_clipboard(
                &mut e,
                &command(c),
                EditCaps::EDITABLE,
                true,
                |_| true
            ));
        }
        for c in ['x', 'v'] {
            assert!(!handle_clipboard(
                &mut e,
                &command(c),
                EditCaps::READ_ONLY,
                false,
                |_| true
            ));
        }
        assert_eq!(e.text(), "password");
        assert_eq!(clipboard::read_text().as_deref(), Some("before"));
        // Copying changes nothing, so it is always possible.
        assert!(handle_clipboard(
            &mut e,
            &command('c'),
            EditCaps::READ_ONLY,
            false,
            |_| true
        ));
        assert_eq!(clipboard::read_text().as_deref(), Some("password"));
    }

    #[test]
    fn pasted_text_is_made_to_fit_the_field() {
        let paste = |text: &str, multiline: bool, accept: fn(char) -> bool| {
            clipboard::write_text(text);
            let mut e = TextEdit::new("old").multiline(multiline);
            e.select_all();
            assert!(handle_clipboard(
                &mut e,
                &command('v'),
                EditCaps::EDITABLE,
                false,
                accept
            ));
            e.text().to_string()
        };
        assert_eq!(paste("a\r\nb\r\n", false, |_| true), "a b");
        assert_eq!(paste("a\r\nb\r\n", true, |_| true), "a\nb\n");
        assert_eq!(paste("1 234 pcs\n", false, |c| c.is_ascii_digit()), "1234");
        // Nothing of it can be used: the selection stays.
        assert_eq!(paste("none", false, |c| c.is_ascii_digit()), "old");
    }

    #[test]
    fn a_failed_copy_does_not_lose_the_text() {
        struct Broken;
        impl clipboard::TextClipboard for Broken {
            fn read(&self) -> Option<String> {
                None
            }
            fn write(&self, _: &str) -> bool {
                false
            }
        }
        clipboard::install(Rc::new(Broken));
        let mut e = TextEdit::new("kept");
        e.select_all();
        for c in ['x', 'v'] {
            handle_clipboard(&mut e, &command(c), EditCaps::EDITABLE, false, |_| true);
        }
        assert_eq!(e.text(), "kept");
    }

    #[test]
    fn keys_that_belong_to_another_layer_are_not_swallowed() {
        let mut e = TextEdit::new("x").multiline(true);
        for k in [
            named(NamedKey::Tab, Modifiers::NONE),
            named(NamedKey::Escape, Modifiers::NONE),
            named(NamedKey::Enter, Modifiers::NONE),
            named(NamedKey::ArrowUp, Modifiers::NONE),
            named(NamedKey::ArrowDown, Modifiers::NONE),
            button(KeyCode::Character('c'), Modifiers::COMMAND),
            button(KeyCode::Character('v'), Modifiers::COMMAND),
        ] {
            assert!(
                !handle_key(&mut e, &k, EditCaps::EDITABLE),
                "{:?} does not belong to the shared keymap",
                k.code
            );
        }
        assert_eq!(e.text(), "x");
    }
}
