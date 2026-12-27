//! Reading and setting the position of a scroll view from the application.

use std::cell::Cell;
use std::rc::Rc;

use silka_core::signals::use_signal;

#[derive(Default)]
struct State {
    offset: Cell<f32>,
    extent: Cell<f32>,
    content: Cell<f32>,
    asked: Cell<Option<f32>>,
    count: Cell<u64>,
}

/// Tells where a [`scroll_view`](super::scroll_view) is scrolled to, and moves
/// it together with a change of its content.
///
/// [`ScrollHandle::jump_to`] is applied while the content is laid out anew, so
/// content can grow and the view move in the same frame. That is what keeps the
/// point under the pointer still while zooming.
#[derive(Clone, Default)]
pub struct ScrollHandle(Rc<State>);

impl ScrollHandle {
    /// A handle not yet connected to a scroll view.
    pub fn new() -> Self {
        Self::default()
    }

    /// How far the content is scrolled, in points.
    pub fn offset(&self) -> f32 {
        self.0.offset.get()
    }

    /// How much of the content is visible at once, in points.
    pub fn extent(&self) -> f32 {
        self.0.extent.get()
    }

    /// The length of the content, in points.
    pub fn content(&self) -> f32 {
        self.0.content.get()
    }

    /// Be at `offset` the next time the scroll view is built, without gliding
    /// there. Rebuild its component for it to happen.
    pub fn jump_to(&self, offset: f32) {
        self.0.asked.set(Some(offset));
        self.0.count.set(self.0.count.get() + 1);
    }

    pub(super) fn count(&self) -> u64 {
        self.0.count.get()
    }

    pub(super) fn take(&self) -> Option<f32> {
        self.0.asked.take()
    }

    pub(super) fn tell(&self, offset: f32, extent: f32, content: f32) {
        self.0.offset.set(offset);
        self.0.extent.set(extent);
        self.0.content.set(content);
    }
}

impl PartialEq for ScrollHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl core::fmt::Debug for ScrollHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ScrollHandle({} of {})", self.offset(), self.content())
    }
}

/// A [`ScrollHandle`] kept by the component being built.
pub fn use_scroll_handle() -> ScrollHandle {
    use_signal(ScrollHandle::new).peek()
}
