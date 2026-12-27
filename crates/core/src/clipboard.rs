//! The text clipboard, as widgets see it.
//!
//! The clipboard of the system belongs to `silka-platform`; a text field must
//! not depend on it. So this is the seam between them: a window installs a
//! [`TextClipboard`] once, and every widget copies and pastes through
//! [`write_text`] and [`read_text`].
//!
//! Until something is installed the text stays inside the program. That is what
//! a test wants: it can copy and paste without touching what the person at the
//! computer has copied.
//!
//! ```
//! use silka_core::clipboard;
//!
//! assert_eq!(clipboard::read_text(), None);
//! assert!(clipboard::write_text("silka"));
//! assert_eq!(clipboard::read_text().as_deref(), Some("silka"));
//! ```

use std::cell::RefCell;
use std::rc::Rc;

/// A place that text is copied to and pasted from.
///
/// ```
/// use silka_core::clipboard::{self, TextClipboard};
/// use std::rc::Rc;
///
/// /// Hands out the same text whatever is copied.
/// struct Fixed;
///
/// impl TextClipboard for Fixed {
///     fn read(&self) -> Option<String> {
///         Some("fixed".into())
///     }
///     fn write(&self, _text: &str) -> bool {
///         false
///     }
/// }
///
/// clipboard::install(Rc::new(Fixed));
/// assert!(!clipboard::write_text("other"));
/// assert_eq!(clipboard::read_text().as_deref(), Some("fixed"));
/// ```
pub trait TextClipboard {
    /// The text that was copied last; `None` when there is no text.
    fn read(&self) -> Option<String>;

    /// Copies `text`. `false` when it did not get there, so that cutting does
    /// not remove what cannot be pasted again.
    fn write(&self, text: &str) -> bool;
}

/// Keeps the text inside the program.
#[derive(Default)]
struct InMemory(RefCell<Option<String>>);

impl TextClipboard for InMemory {
    fn read(&self) -> Option<String> {
        self.0.borrow().clone()
    }

    fn write(&self, text: &str) -> bool {
        *self.0.borrow_mut() = Some(text.to_string());
        true
    }
}

thread_local! {
    static CURRENT: RefCell<Rc<dyn TextClipboard>> =
        RefCell::new(Rc::new(InMemory::default()));
}

/// Uses `clipboard` for every widget on this thread from now on.
pub fn install(clipboard: Rc<dyn TextClipboard>) {
    CURRENT.set(clipboard);
}

/// The text on the clipboard; `None` when there is none.
pub fn read_text() -> Option<String> {
    current().read()
}

/// Puts `text` on the clipboard and says whether that worked.
pub fn write_text(text: &str) -> bool {
    current().write(text)
}

/// Taken out before it is used: a system may run other code of this thread
/// while it hands over the text.
fn current() -> Rc<dyn TextClipboard> {
    CURRENT.with_borrow(Rc::clone)
}
